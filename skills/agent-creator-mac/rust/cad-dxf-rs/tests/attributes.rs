use cad_dxf_rs::dxf::parser::parse_bytes;
use cad_dxf_rs::dxf::summary::compute_entities_extents_checked;
use cad_dxf_rs::render::scene::{build_scene, TextHAlign, TextVAlign};
use cad_dxf_rs::render::{preview, PreviewOptions};
use std::fs;

fn drawing(attributes: &str) -> String {
    format!(
        "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nROOM\n0\nENDBLK\n0\nENDSEC\n\
        0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nROOM\n10\n1000\n20\n500\n41\n2\n66\n1\n\
        0\nATTRIB\n5\n35\n2\nNAME\n{attributes}0\nSEQEND\n0\nENDSEC\n0\nEOF\n"
    )
}

#[test]
fn embedded_attribute_438_chars_survive_svg_and_png() {
    let expected = format!(
        "LABEL: FIRST LINE\n{}\nSECOND LINE",
        "TAIL 1234567890. ".repeat(24)
    );
    assert_eq!(expected.chars().count(), 438);
    let encoded = expected.replace('\n', r"\P");
    let (prefix, tail) = encoded.split_at(250);
    let source = drawing(&format!(
        "10\n999\n20\n999\n40\n12\n1\nLABEL: FIRST LINE\n\
        100\nAcDbAttribute\n70\n0\n71\n2\n101\nEmbedded Object\n10\n0\n20\n0\n\
        40\n2.5\n41\n0\n71\n1\n72\n5\n3\n{prefix}\n1\n{tail}\n"
    ));
    let doc = parse_bytes(source.as_bytes(), "long").unwrap();
    let (bbox, warnings) = compute_entities_extents_checked(&doc, &doc.modelspace_entities());
    assert!(warnings.is_empty() && bbox.max_x > 650.0 && bbox.min_y == -9.25);
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("room.dxf");
    fs::write(&input, source).unwrap();
    let opts = PreviewOptions {
        width_in: 32.,
        height_in: 2.,
        ..Default::default()
    };
    for name in ["room.svg", "room.png"] {
        let output = tmp.path().join(name);
        let report = preview(input.to_str().unwrap(), output.to_str().unwrap(), &opts);
        assert_eq!(report["ok"], true, "{report}");
        assert!(report.get("incomplete").is_none(), "{report}");
    }
    let svg = fs::read_to_string(tmp.path().join("room.svg")).unwrap();
    let lines: Vec<_> = svg
        .lines()
        .filter(|l| l.contains("<text "))
        .map(|l| {
            l.split_once('>')
                .unwrap()
                .1
                .strip_suffix("</text>")
                .unwrap()
        })
        .collect();
    assert_eq!(lines.join("\n"), expected);

    // Read the actual PNG, requiring three separate ink bands, a long
    // middle row and clear margins. Compare all pixels to the same text
    // independently supplied as a single, unsplit MTEXT record.
    let png = fs::read(tmp.path().join("room.png")).unwrap();
    let image = tiny_skia::Pixmap::decode_png(&png).unwrap();
    let mut widths = Vec::new();
    let mut in_line = false;
    for y in 0..image.height() {
        let right = (0..image.width())
            .rev()
            .find(|&x| image.pixel(x, y).unwrap().red() < 225);
        if let Some(x) = right {
            if !in_line {
                widths.push(0u32);
            }
            let w = widths.last_mut().unwrap();
            *w = (*w).max(x);
        }
        in_line = right.is_some();
    }
    assert!(
        matches!(&widths[..], [a,b,c] if a > c && *c > 80 && *b > 4400 && *b < 4795),
        "{widths:?}"
    );
    let reference = format!(
        "0\nSECTION\n2\nENTITIES\n0\nMTEXT\n40\n2.5\n71\n1\n1\n{encoded}\n0\nENDSEC\n0\nEOF\n"
    );
    let doc = parse_bytes(reference.as_bytes(), "reference").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    let expected_png =
        cad_dxf_rs::render::raster::render_scene_png_bytes(&scene, 32., 2., 150).unwrap();
    assert_eq!(
        image.data(),
        tiny_skia::Pixmap::decode_png(&expected_png).unwrap().data()
    );
}

#[test]
fn continued_attribute_and_embedded_position_do_not_change_plain_or_hidden_labels() {
    let raw = drawing(
        "10\n3\n20\n7\n40\n2\n41\n0.8\n3\nA\\\n3\nPB\n1\nC\n\
        0\nATTRIB\n5\n36\n70\n1\n1\nPRIVATE\n101\nEmbedded Object\n1\nHIDDEN\n\
        0\nATTRIB\n5\n37\n1\nAB\n10\n12\n20\n23\n40\n3\n\
        0\nATTRIB\n5\n38\n62\n1\n1\nFIRST\n101\nEmbedded Object\n10\n8\n20\n9\n\
        40\n4\n71\n5\n11\n0\n21\n1\n1\nFIRST\\PSECOND\n\
        0\nATTRIB\n5\n39\n1\nOLD\n0\nMTEXT\n10\n20\n20\n12\n3\nONE\\P\n1\nTWO\n",
    );
    let doc = parse_bytes(raw.as_bytes(), "mixed").unwrap();
    let scene = build_scene(&doc, "Model", false).unwrap();
    assert!(!scene.incomplete && scene.texts.len() == 4);
    let t = &scene.texts;
    assert_eq!(t[0].lines, ["A", "BC"]);
    assert_eq!((t[0].pos.x, t[0].pos.y, t[0].width_factor), (3., 7., 0.8));
    assert_eq!(t[1].lines, ["AB"]);
    assert_eq!((t[1].pos.x, t[1].pos.y, t[1].height), (12., 23., 3.));
    assert_eq!(t[2].lines, ["FIRST", "SECOND"]);
    assert_eq!((t[2].pos.x, t[2].pos.y, t[2].height), (8., 9., 4.));
    assert_eq!(
        (t[2].halign, t[2].valign),
        (TextHAlign::Center, TextVAlign::Middle)
    );
    assert!(t[2].color[0] > t[2].color[1] && (t[2].rotation_rad.to_degrees() - 90.).abs() < 1e-8);
    assert_eq!(t[3].lines, ["ONE", "TWO"]);
}

#[test]
fn incomplete_attribute_records_are_reported_in_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.dxf");
    let svg = tmp.path().join("sample.svg");
    for (tags, reason) in [
        ("71\n2\n1\nPLAIN\n", "missing embedded MTEXT"),
        (
            "1\nPLAIN\n101\nEmbedded Object\n3\nPART\n",
            "incomplete embedded MTEXT",
        ),
        (
            "101\nEmbedded Object\n1\nA\n101\nEmbedded Object\n1\nB\n",
            "multiple embedded",
        ),
        ("101\nEmbedded Object\n72\n3\n1\nA\n", "flow direction"),
        ("101\nEmbedded Object\n1\nA\\ZB\n", "control or field"),
    ] {
        fs::write(&path, drawing(tags)).unwrap();
        let report = preview(
            path.to_str().unwrap(),
            svg.to_str().unwrap(),
            &PreviewOptions::default(),
        );
        assert_eq!(report["incomplete"], true, "{report}");
        let warnings = report["warnings"].to_string();
        assert!(
            warnings.contains("ATTRIB (#35)")
                && warnings.contains("ROOM")
                && warnings.contains(reason),
            "{warnings}"
        );
    }
}
