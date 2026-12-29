use cad_dxf_rs::dxf::parser::parse_bytes;
use cad_dxf_rs::dxf::summary::{compute_entities_extents_checked, load_cached};
use cad_dxf_rs::render::raster::render_scene_png_bytes;
use cad_dxf_rs::render::scene::{build_scene, Scene};
use cad_dxf_rs::render::svg::render_scene_svg_string;
use serde_json::Value;
use std::{fs, process::Command};

fn drawing(entities: &str) -> String {
    format!("0\nSECTION\n2\nENTITIES\n{entities}0\nENDSEC\n0\nEOF\n")
}

fn sheet(entities: &str, normal: &str) -> Scene {
    let dxf=drawing(&format!("{entities}0\nVIEWPORT\n67\n1\n69\n3\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n45\n100\n{normal}"));
    let doc = parse_bytes(dxf.as_bytes(), "viewport").unwrap();
    build_scene(&doc, "Layout1", false).unwrap()
}

#[test]
fn declared_legacy_encoding_precedes_byte_valid_utf8_and_cr_only_works() {
    for cp in ["ANSI_936", "ansi_936"] {
        let src=format!("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1018\n9\n$DWGCODEPAGE\n3\n{cp}\n0\nENDSEC\n{}",
            drawing("0\nLINE\n8\n墙图楼平一\n10\n0\n20\n0\n11\n1\n21\n1\n"));
        let (bytes, _, err) = encoding_rs::GBK.encode(&src);
        assert!(!err && std::str::from_utf8(&bytes).is_ok());
        for sep in ["\n", "\r", "\r\n"] {
            let raw = std::str::from_utf8(&bytes).unwrap().replace('\n', sep);
            let doc = parse_bytes(raw.as_bytes(), "GBK").unwrap();
            assert_eq!(doc.entities[0].common.layer, "墙图楼平一");
        }
    }
}

#[test]
fn reactor_is_not_owner_and_escaped_names_are_decoded() {
    let raw=drawing("0\nLINE\n5\n33\n102\n{ACAD_REACTORS\n330\n34\n102\n}\n330\n2F\n67\n1\n8\n\\U+8f74\\U+7ebf\n10\n0\n20\n0\n11\n100\n21\n0\n");
    let doc = parse_bytes(raw.as_bytes(), "reactor").unwrap();
    assert_eq!(doc.entities[0].common.owner_handle, "2F");
    assert_eq!(doc.entities[0].common.layer, "轴线");
}

#[test]
fn clockwise_hatch_quadrants_match_their_counterclockwise_bounds() {
    for (edge, y) in [
        ("2\n10\n0\n20\n0\n40\n100\n", 100.),
        ("3\n10\n0\n20\n0\n11\n100\n21\n0\n40\n0.5\n", 50.),
    ] {
        let raw=drawing(&format!("0\nHATCH\n70\n1\n91\n1\n92\n1\n93\n3\n72\n{edge}50\n270\n51\n360\n73\n0\n72\n1\n10\n100\n20\n0\n11\n0\n21\n0\n72\n1\n10\n0\n20\n0\n11\n0\n21\n{y}\n97\n0\n"));
        let doc = parse_bytes(raw.as_bytes(), "clockwise").unwrap();
        let (bbox, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
        let scene = build_scene(&doc, "Model", false).unwrap();
        assert!(warnings.is_empty() && !scene.incomplete);
        for b in [bbox, scene.bbox] {
            assert!(
                b.min_x.abs() < 1e-8
                    && b.min_y.abs() < 1e-8
                    && (b.max_x - 100.).abs() < 1e-8
                    && (b.max_y - y).abs() < 1e-8
            );
        }
    }
}

#[test]
fn multileader_paths_labels_and_skipped_entities_are_reported() {
    let raw=drawing("0\nMULTILEADER\n5\n30\n300\nCONTEXT_DATA{\n41\n20\n304\nLEVEL 1200\n12\n1000\n22\n1000\n302\nLEADER{\n10\n990\n20\n990\n304\nLEADER_LINE{\n10\n50\n20\n50\n10\n600\n20\n1000\n305\n}\n303\n}\n301\n}\n0\n3DSOLID\n5\n31\n");
    let doc = parse_bytes(raw.as_bytes(), "partial").unwrap();
    let (bbox, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(bbox.max_x >= 1000. && bbox.max_y >= 1000.);
    assert!(scene.incomplete && scene.polylines[0].points.len() == 3);
    assert_eq!(scene.texts[0].lines, ["LEVEL 1200"]);
    for w in [warnings, scene.warnings] {
        assert!(w
            .iter()
            .any(|m| m.contains("MULTILEADER (#30)") && m.contains("AutoCAD")));
        assert!(w.iter().any(|m| m.contains("3DSOLID (#31)")));
    }
}

#[test]
fn projected_ocs_circle_text_and_hatch_elevation() {
    let normal = "210\n0\n220\n-1\n230\n0\n";
    let entities=format!("0\nCIRCLE\n10\n0\n20\n0\n40\n25\n{normal}0\nTEXT\n1\nA\n10\n1\n20\n2\n40\n10\n{normal}0\nHATCH\n30\n15\n70\n1\n91\n1\n92\n2\n72\n0\n73\n1\n93\n3\n10\n0\n20\n0\n10\n10\n20\n0\n10\n5\n20\n8\n97\n0\n");
    let model = sheet(&entities, "16\n0\n26\n0\n36\n1\n");
    assert!(model.viewports[0].polylines[0]
        .points
        .iter()
        .all(|p| (p.y - 50.).abs() < 1e-8));
    let front = sheet(&entities, "16\n0\n26\n-1\n36\n0\n");
    let vp = &front.viewports[0];
    assert!(vp.polylines[0]
        .points
        .iter()
        .any(|p| (p.y - 75.).abs() < 1e-8));
    assert_eq!(vp.texts[0].height, 10.);
    assert_eq!(vp.texts[0].pos.y, 52.);
    assert!(vp.polygons[0].loops[0]
        .iter()
        .all(|p| (p.y - 65.).abs() < 1e-8));
}

#[test]
fn polyface_uses_face_indices_and_vertical_vertices() {
    let mut m = "0\nPOLYLINE\n70\n64\n".to_string();
    for (x, z) in [(0, 0), (10, 0), (5, 20)] {
        m += &format!("0\nVERTEX\n70\n192\n10\n{x}\n20\n0\n30\n{z}\n");
    }
    m += "0\nVERTEX\n70\n128\n71\n1\n72\n-2\n73\n3\n74\n0\n0\nSEQEND\n";
    let front = sheet(&m, "16\n0\n26\n-1\n36\n0\n");
    let edges = &front.viewports[0].polylines;
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[1].points[0].y, 70.);
}

#[test]
fn long_crossing_line_survives_clipping_and_png_rasterization() {
    let s = sheet(
        "0\nLINE\n10\n-1000000000\n20\n0\n11\n1000000000\n21\n0\n",
        "",
    );
    let bytes = render_scene_png_bytes(&s, 4., 4., 100).unwrap();
    let image = tiny_skia::Pixmap::decode_png(&bytes).unwrap();
    let ink = (50..350)
        .filter(|&x| (197..203).any(|y| image.pixel(x, y).unwrap().red() < 230))
        .count();
    assert!(ink > 290, "visible interior columns: {ink}");
}

#[test]
fn svg_strokes_and_bottom_attached_multiline_text() {
    let raw = drawing(
        "0\nLINE\n10\n0\n20\n0\n11\n12\n21\n8\n0\nMTEXT\n71\n7\n10\n0\n20\n0\n40\n1\n1\nA\\PB\n",
    );
    let doc = parse_bytes(raw.as_bytes(), "metres").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    let svg = render_scene_svg_string(&scene, 1.4, 800.);
    let weight = svg
        .split("stroke-width: ")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!(weight > 0.0 && weight < 0.05);
    assert!(
        svg.contains("y=\"7.830\"") && svg.contains("y=\"9.180\""),
        "{svg}"
    );
}

#[test]
fn mirrored_insert_keeps_text_handedness() {
    let raw=format!("0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n0\nTEXT\n10\n0\n20\n0\n1\nAB\n40\n2\n0\nENDBLK\n0\nENDSEC\n{}",drawing("0\nINSERT\n2\nB\n41\n-1\n42\n1\n"));
    let doc = parse_bytes(raw.as_bytes(), "mirror").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(scene.texts[0].rotation_rad.abs() < 1e-9 && scene.texts[0].width_factor < 0.);
    assert!(render_scene_svg_string(&scene, 1.4, 800.).contains("scale(-1.000000 1)"));
}

#[test]
fn cli_expands_home_and_rejects_non_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("input.dxf");
    fs::write(&path, drawing("0\nPOINT\n10\n1\n20\n2\n")).unwrap();
    for mode in ["summary", "preview"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cad-dxf-rs"));
        cmd.env("HOME", tmp.path()).arg(mode).arg("~/input.dxf");
        if mode == "preview" {
            cmd.arg(tmp.path().join("v.svg"));
        }
        let o = cmd.output().unwrap();
        let result: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(result["ok"], true, "{result}");
    }
    assert!(load_cached(tmp.path()).is_err());
}

#[test]
fn regular_polygon_mesh_keeps_grid_order_and_independent_m_n_closure() {
    for (m, n, flags) in [(2, 2, 16), (3, 4, 17), (3, 4, 48), (3, 4, 49)] {
        let mut mesh = format!("0\nPOLYLINE\n70\n{flags}\n71\n{m}\n72\n{n}\n");
        for i in 0..m {
            for j in 0..n {
                mesh += &format!("0\nVERTEX\n70\n64\n10\n{i}\n20\n{j}\n30\n{}\n", i + j);
            }
        }
        mesh += "0\nSEQEND\n";
        let s = sheet(&mesh, "");
        assert!(!s.incomplete, "{:?}", s.warnings);
        let lines = &s.viewports[0].polylines;
        assert_eq!(lines.len(), m + n);
        for (i, row) in lines[..m].iter().enumerate() {
            assert_eq!(row.points.len(), n);
            assert_eq!(row.closed, flags & 32 != 0);
            for (j, p) in row.points.iter().enumerate() {
                assert_eq!((p.x, p.y), (i as f64 + 50., j as f64 + 50.));
                assert_eq!(lines[m + j].points[i], *p);
            }
        }
        for col in &lines[m..] {
            assert_eq!(col.closed, flags & 1 != 0);
        }
        let bad = mesh.replace(&format!("71\n{m}\n"), "71\n99999\n");
        assert!(sheet(&bad, "").incomplete);
    }
}
