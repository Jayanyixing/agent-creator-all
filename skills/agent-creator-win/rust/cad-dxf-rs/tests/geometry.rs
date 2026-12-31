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

#[test]
fn dimension_graphics_follow_the_ocs_and_clone_offset_in_model_and_viewport() {
    let blocks = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\n*D1\n0\nLINE\n10\n2\n20\n1\n11\n8\n21\n7\n0\nENDBLK\n0\nENDSEC\n";
    let viewport = "0\nVIEWPORT\n67\n1\n69\n3\n68\n2\n10\n50\n20\n50\n40\n100\n41\n100\n45\n100\n16\n0\n26\n-1\n36\n0\n";
    for (normal, expected) in [
        ("210\n0\n220\n-1\n230\n0\n", [12., 15., 18., 15.]),
        ("210\n0\n220\n0\n230\n-1\n", [-18., 4., -12., 10.]),
        ("", [12., 4., 18., 10.]),
    ] {
        let raw = blocks.to_owned()
            + &drawing(&format!(
            "0\nDIMENSION\n5\n35\n2\n*D1\n11\n5\n21\n4\n31\n-15\n12\n10\n22\n3\n{normal}{viewport}"
        ));
        let doc = parse_bytes(raw.as_bytes(), "dimension").unwrap();
        let (bbox, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
        let scene = build_scene(&doc, "Model", false).unwrap();
        assert!(warnings.is_empty() && !scene.incomplete);
        for b in [bbox, scene.bbox] {
            assert_eq!([b.min_x, b.min_y, b.max_x, b.max_y], expected);
        }
        if normal.contains("-1\n230") {
            let sheet = build_scene(&doc, "Layout1", false).unwrap();
            let line = &sheet.viewports[0].polylines[0].points;
            assert_eq!(
                (line[0].x, line[0].y, line[1].x, line[1].y),
                (62., 54., 68., 60.)
            );
        }
    }
}

#[test]
fn absent_dimension_block_reports_the_fallback_and_preserves_fractional_measurements() {
    let raw =
        drawing("0\nDIMENSION\n5\n35\n2\n*D2\n10\n-5\n20\n0\n11\n5\n21\n4\n42\n3.25\n230\n-1\n");
    let doc = parse_bytes(raw.as_bytes(), "dimension").unwrap();
    let (bounds, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(scene.incomplete && warnings[0].contains("DIMENSION (#35)"));
    assert_eq!(bounds.min_x, -5.);
    assert_eq!(bounds.max_x, -5.);
    assert_eq!(scene.texts[0].pos.x, -5.);
    assert_eq!(scene.texts[0].lines, ["3.25"]);
}

#[test]
fn two_point_text_tracks_the_baseline_in_summary_svg_and_png() {
    for mode in [3, 5] {
        let raw = drawing(&format!(
            "0\nTEXT\n1\nROOM LABEL\n72\n{mode}\n10\n25\n20\n100\n11\n25\n21\n1300\n40\n100\n"
        ));
        let doc = parse_bytes(raw.as_bytes(), "fitted text").unwrap();
        let (bounds, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
        let scene = build_scene(&doc, "Model", false).unwrap();
        assert!(warnings.is_empty() && !scene.incomplete);
        let label = &scene.texts[0];
        assert_eq!((label.pos.x, label.pos.y), (25., 100.));
        assert!((label.rotation_rad.to_degrees() - 90.).abs() < 1e-8);
        if mode == 5 {
            assert_eq!(label.height, 100.);
        } else {
            assert!(label.height > 100.);
        }
        for b in [scene.bbox, bounds] {
            assert!((b.min_y - 100.).abs() < 1e-8 && (b.max_y - 1300.).abs() < 1e-8);
            assert!((b.max_x - 25.).abs() < 1e-8 && (b.min_x + label.height - 25.).abs() < 1e-8);
        }
        let svg = render_scene_svg_string(&scene, 1.4, 800.);
        assert!(svg.contains("textLength=\"1200.000000\"") && svg.contains("rotate(-90.00"));
        let png = render_scene_png_bytes(&scene, 2., 6., 100).unwrap();
        let image = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let ink = |y| (0..200).any(|x| image.pixel(x, y).unwrap().red() < 200);
        assert!((0..65).any(ink) && (535..600).any(ink));
    }
}

#[test]
fn summary_respects_right_attachment_and_rotated_multiline_text() {
    for tags in [
        "0\nTEXT\n1\nRIGHT\n10\n100\n20\n100\n11\n0\n21\n0\n40\n20\n72\n2\n",
        "0\nMTEXT\n1\nFIRST\\PSECOND\n10\n0\n20\n0\n40\n50\n71\n9\n50\n90\n",
    ] {
        let doc = parse_bytes(drawing(tags).as_bytes(), "aligned text").unwrap();
        let (bounds, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
        assert!(warnings.is_empty());
        assert!(bounds.max_x.abs() < 1e-8 && bounds.min_x < -50.);
        if tags.contains("MTEXT") {
            assert!((bounds.min_x + 117.5).abs() < 1e-8);
            assert!(bounds.max_y.abs() < 1e-8 && bounds.min_y < -100.);
        }
    }
}

#[test]
fn short_wide_labels_have_clear_margins_at_both_ends_in_png() {
    for align in [0, 1, 2] {
        let raw = drawing(&format!(
            "0\nTEXT\n1\nROOM LABEL\n72\n{align}\n10\n0\n20\n0\n11\n0\n21\n0\n40\n100\n"
        ));
        let doc = parse_bytes(raw.as_bytes(), "room").unwrap();
        let scene = build_scene(&doc, "Model", false).unwrap();
        let png = render_scene_png_bytes(&scene, 5., 4., 100).unwrap();
        let image = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let ink = |x| (0..400).any(|y| image.pixel(x, y).unwrap().red() < 225);
        assert!(!(0..8).any(ink) && !(492..500).any(ink));
        assert!((8..60).any(ink) && (440..492).any(ink));
    }
}

#[test]
fn text_generation_flags_reflect_about_the_anchor_and_keep_fitted_endpoints() {
    for flags in [2, 4, 6] {
        let raw = drawing(&format!(
            "0\nTEXT\n1\nHALL\n10\n5\n20\n20\n40\n10\n71\n{flags}\n"
        ));
        let doc = parse_bytes(raw.as_bytes(), "mirrored").unwrap();
        let (bounds, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
        let scene = build_scene(&doc, "Model", false).unwrap();
        assert!(warnings.is_empty() && !scene.incomplete);
        for b in [bounds, scene.bbox] {
            let (anchor_x, anchor_y) = (
                if flags & 2 != 0 { b.max_x } else { b.min_x },
                if flags & 4 != 0 { b.max_y } else { b.min_y },
            );
            assert!((anchor_x - 5.).abs() < 1e-6 && (anchor_y - 20.).abs() < 1e-6);
        }
    }
    for kind in ["TEXT", "ATTRIB"] {
        let raw = drawing(&format!(
            "0\n{kind}\n100\nAcDbText\n1\nHALL\n10\n5\n20\n20\n11\n55\n21\n20\n40\n10\n71\n2\n72\n5\n{}",
            if kind == "ATTRIB" { "100\nAcDbAttribute\n2\nNAME\n70\n0\n71\n1\n72\n0\n" } else { "" }
        ));
        let doc = parse_bytes(raw.as_bytes(), "fitted mirror").unwrap();
        let scene = build_scene(&doc, "Model", false).unwrap();
        assert!((scene.bbox.min_x - 5.).abs() < 1e-6 && (scene.bbox.max_x - 55.).abs() < 1e-6);
        assert!(scene.texts[0].width_factor < 0.);
        assert!(render_scene_svg_string(&scene, 1.4, 800.).contains("scale(-1.000000 1)"));
    }
}

#[test]
fn narrow_mtext_wraps_words_and_cjk_without_losing_explicit_breaks() {
    let raw = drawing(
        "0\nMTEXT\n5\n3A\n10\n10\n20\n20\n40\n100\n41\n850\n1\nROOM 101 ROOM 102 ROOM 103 ROOM 104 ROOM 105 ROOM 106\\P\\P一二三四五六七八九十甲乙丙丁\n",
    );
    let doc = parse_bytes(raw.as_bytes(), "notes").unwrap();
    let (bounds, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(scene.incomplete);
    for w in [&warnings, &scene.warnings] {
        assert!(w
            .iter()
            .any(|s| s.contains("MTEXT (#3A)") && s.contains("wrapping")));
    }
    let lines = &scene.texts[0].lines;
    let blank = lines.iter().position(String::is_empty).unwrap();
    assert!(blank >= 4);
    assert_eq!(
        lines[..blank].join(" "),
        "ROOM 101 ROOM 102 ROOM 103 ROOM 104 ROOM 105 ROOM 106"
    );
    assert_eq!(lines[blank + 1..].concat(), "一二三四五六七八九十甲乙丙丁");
    assert!(lines.len() >= blank + 3);
    for b in [bounds, scene.bbox] {
        assert_eq!((b.min_x, b.max_y), (10., 20.));
        assert!(b.max_x < 1150. && b.min_y < -700.);
    }
    let svg = render_scene_svg_string(&scene, 1.4, 800.);
    assert_eq!(svg.matches("<text ").count(), lines.len() - 1);
    let narrow = drawing("0\nMTEXT\n40\n100\n41\n0.5\n1\n123\\P45\n");
    let doc = parse_bytes(narrow.as_bytes(), "narrow").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(scene.incomplete);
    assert_eq!(scene.texts[0].lines, ["1", "2", "3", "4", "5"]);
}

#[test]
fn short_labels_keep_ascenders_and_descenders_inside_the_png_frame() {
    for (label, angle) in [("墙", 0), ("gy", 0), ("gy", 90), ("墙", 180)] {
        let raw = drawing(&format!(
            "0\nTEXT\n1\n{label}\n10\n0\n20\n0\n40\n100\n50\n{angle}\n"
        ));
        let doc = parse_bytes(raw.as_bytes(), "short label").unwrap();
        let scene = build_scene(&doc, "Model", false).unwrap();
        let png = render_scene_png_bytes(&scene, 4., 3., 100).unwrap();
        let image = tiny_skia::Pixmap::decode_png(&png).unwrap();
        let mut ink = 0;
        for y in 0..image.height() {
            for x in 0..image.width() {
                if image.pixel(x, y).unwrap().red() < 225 {
                    ink += 1;
                    assert!(
                        (6..394).contains(&x) && (6..294).contains(&y),
                        "{label} at {angle} clipped near ({x}, {y})"
                    );
                }
            }
        }
        assert!(ink > 100);
    }
}

#[test]
fn skip_section_validates_numeric_tags_and_aligned_text_allows_zero_nominal_height() {
    let bad_classes = "0\nSECTION\n2\nCLASSES\n0\nCLASS\n90\nnot_an_int\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nENDSEC\n0\nEOF\n";
    assert!(
        parse_bytes(bad_classes.as_bytes(), "bad classes").is_err(),
        "corrupt integer in CLASSES must be rejected"
    );

    // ALIGNED (72=3) derives height from two-point baseline length even if group 40 is 0.0.
    let aligned_zero_h =
        drawing("0\nTEXT\n1\nROOM\n72\n3\n10\n0\n20\n0\n11\n400\n21\n0\n40\n0.0\n");
    let doc = parse_bytes(aligned_zero_h.as_bytes(), "aligned0").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(
        !scene.incomplete,
        "unexpected warnings: {:?}",
        scene.warnings
    );
    assert_eq!(scene.texts.len(), 1);
    assert!(
        scene.texts[0].height > 10.0,
        "height={}",
        scene.texts[0].height
    );
}

#[test]
fn svg_sanitizes_xml_control_chars_preserves_text_and_clips_giant_viewport_hatch() {
    // 1. Control chars stripped & <text> matching stroke-width pattern never mutated.
    let raw = drawing(
        "0\nLINE\n10\n0\n20\n0\n11\n1000\n21\n0\n\
         0\nTEXT\n1\nBELL\\U+0007NUL\\U+0000 CSS stroke-width: 0.0001 px\n10\n10\n20\n50\n40\n20\n",
    );
    let doc = parse_bytes(raw.as_bytes(), "xml_text").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    let svg = render_scene_svg_string(&scene, 1.4, 800.0);
    assert!(!svg.contains('\x00') && !svg.contains('\x07'));
    assert!(svg.contains("CSS stroke-width: 0.0001 px"), "{svg}");
    assert!(!svg.contains("stroke-width: 3"), "{svg}");

    // 2. Extreme coordinates (-1e308..1e308) reject non-finite PNG preview bounds.
    let huge = drawing("0\nLINE\n10\n-1e308\n20\n0\n11\n1e308\n21\n100\n");
    let huge_doc = parse_bytes(huge.as_bytes(), "huge").unwrap();
    let huge_scene = build_scene(&huge_doc, "Model", false).unwrap();
    assert!(render_scene_png_bytes(&huge_scene, 4.0, 3.0, 100).is_err());

    // 3. Giant crossing solid HATCH in PaperSpace viewport clips in f64 and renders non-white.
    let hatch_vp = concat!(
        "0\nSECTION\n2\nENTITIES\n",
        "0\nHATCH\n8\n0\n62\n1\n70\n1\n91\n1\n92\n2\n72\n0\n73\n1\n93\n4\n",
        "10\n-1e9\n20\n-1e9\n10\n1e9\n20\n-1e9\n10\n1e9\n20\n1e9\n10\n-1e9\n20\n1e9\n",
        "0\nVIEWPORT\n67\n1\n69\n2\n68\n2\n10\n50\n20\n50\n40\n80\n41\n60\n",
        "12\n0\n22\n0\n45\n100\n16\n0\n26\n0\n36\n1\n",
        "0\nENDSEC\n0\nEOF\n"
    );
    let hdoc = parse_bytes(hatch_vp.as_bytes(), "giant_hatch").unwrap();
    let hscene = build_scene(&hdoc, "Layout1", false).unwrap();
    let png = render_scene_png_bytes(&hscene, 4.0, 3.0, 100).unwrap();
    let pix = tiny_skia::Pixmap::decode_png(&png).unwrap();
    let non_white = pix
        .pixels()
        .iter()
        .filter(|p| p.red() < 250 || p.green() < 250 || p.blue() < 250)
        .count();
    assert!(
        non_white > 1000,
        "giant clipped viewport hatch vanished: non_white={non_white}"
    );

    // 4. Lowercase $ACADVER = ac1015 with ANSI_936 GB18030 decodes cleanly.
    let mut gb = Vec::new();
    gb.extend_from_slice(
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nac1015\n9\n$DWGCODEPAGE\n3\nANSI_936\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n",
    );
    let (encoded_layer, _, _) = encoding_rs::GB18030.encode("墙线");
    gb.extend_from_slice(&encoded_layer);
    gb.extend_from_slice(b"\n10\n0\n20\n0\n40\n10\n1\n");
    let (encoded_text, _, _) = encoding_rs::GB18030.encode("一层平面");
    gb.extend_from_slice(&encoded_text);
    gb.extend_from_slice(b"\n0\nENDSEC\n0\nEOF\n");
    let gdoc = parse_bytes(&gb, "gb_lower").unwrap();
    assert_eq!(gdoc.entities.len(), 1);
}
