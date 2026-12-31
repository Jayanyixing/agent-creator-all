//! AutoCAD Color Index (ACI 1..=255), TrueColor (group 420), and white-paper contrast remapping.
//! Exact port of `render.py`'s `_PAPER_COLORS` + WCAG >= 4.0 darkening + `_is_tint` preservation.

/// Paper background color (#ffffff).
pub const PAPER_RGB: [u8; 3] = [255, 255, 255];
pub const PAPER_HEX: &str = "#ffffff";
pub const MIN_CONTRAST: f64 = 4.0;

/// Standard AutoCAD Color Index (ACI) 0..=255 RGB palette (matching AutoCAD & ezdxf).
/// Index 0 = ByBlock (black placeholder), Index 7 = White/Black (mapped to dark on white paper).
pub static ACI_PALETTE: [[u8; 3]; 256] = [
    [0, 0, 0],       // 0 ByBlock
    [255, 0, 0],     // 1 Red
    [255, 255, 0],   // 2 Yellow
    [0, 255, 0],     // 3 Green
    [0, 255, 255],   // 4 Cyan
    [0, 0, 255],     // 5 Blue
    [255, 0, 255],   // 6 Magenta
    [0, 0, 0],       // 7 White/Black -> black on white paper
    [128, 128, 128], // 8 Dark Grey
    [192, 192, 192], // 9 Light Grey
    // 10..249 full AutoCAD ACI hue/value ramp
    [255, 0, 0],
    [255, 127, 127],
    [204, 0, 0],
    [204, 102, 102],
    [153, 0, 0],
    [153, 76, 76],
    [127, 0, 0],
    [127, 63, 63],
    [76, 0, 0],
    [76, 38, 38],
    [255, 63, 0],
    [255, 159, 127],
    [204, 51, 0],
    [204, 127, 102],
    [153, 38, 0],
    [153, 95, 76],
    [127, 31, 0],
    [127, 79, 63],
    [76, 19, 0],
    [76, 47, 38],
    [255, 127, 0],
    [255, 191, 127],
    [204, 102, 0],
    [204, 153, 102],
    [153, 76, 0],
    [153, 114, 76],
    [127, 63, 0],
    [127, 95, 63],
    [76, 38, 0],
    [76, 57, 38],
    [255, 191, 0],
    [255, 223, 127],
    [204, 153, 0],
    [204, 178, 102],
    [153, 114, 0],
    [153, 133, 76],
    [127, 95, 0],
    [127, 111, 63],
    [76, 57, 0],
    [76, 66, 38],
    [255, 255, 0],
    [255, 255, 127],
    [204, 204, 0],
    [204, 204, 102],
    [153, 153, 0],
    [153, 153, 76],
    [127, 127, 0],
    [127, 127, 63],
    [76, 76, 0],
    [76, 76, 38],
    [191, 255, 0],
    [223, 255, 127],
    [153, 204, 0],
    [178, 204, 102],
    [114, 153, 0],
    [133, 153, 76],
    [95, 127, 0],
    [111, 127, 63],
    [57, 76, 0],
    [66, 76, 38],
    [127, 255, 0],
    [191, 255, 127],
    [102, 204, 0],
    [153, 204, 102],
    [76, 153, 0],
    [114, 153, 76],
    [63, 127, 0],
    [95, 127, 63],
    [38, 76, 0],
    [57, 76, 38],
    [63, 255, 0],
    [159, 255, 127],
    [51, 204, 0],
    [127, 204, 102],
    [38, 153, 0],
    [95, 153, 76],
    [31, 127, 0],
    [79, 127, 63],
    [19, 76, 0],
    [47, 76, 38],
    [0, 255, 0],
    [127, 255, 127],
    [0, 204, 0],
    [102, 204, 102],
    [0, 153, 0],
    [76, 153, 76],
    [0, 127, 0],
    [63, 127, 63],
    [0, 76, 0],
    [38, 76, 38],
    [0, 255, 63],
    [127, 255, 159],
    [0, 204, 51],
    [102, 204, 127],
    [0, 153, 38],
    [76, 153, 95],
    [0, 127, 31],
    [63, 127, 79],
    [0, 76, 19],
    [38, 76, 47],
    [0, 255, 127],
    [127, 255, 191],
    [0, 204, 102],
    [102, 204, 153],
    [0, 153, 76],
    [76, 153, 114],
    [0, 127, 63],
    [63, 127, 95],
    [0, 76, 38],
    [38, 76, 57],
    [0, 255, 191],
    [127, 255, 223],
    [0, 204, 153],
    [102, 204, 178],
    [0, 153, 114],
    [76, 153, 133],
    [0, 127, 95],
    [63, 127, 111],
    [0, 76, 57],
    [38, 76, 66],
    [0, 255, 255],
    [127, 255, 255],
    [0, 204, 204],
    [102, 204, 204],
    [0, 153, 153],
    [76, 153, 153],
    [0, 127, 127],
    [63, 127, 127],
    [0, 76, 76],
    [38, 76, 76],
    [0, 191, 255],
    [127, 223, 255],
    [0, 153, 204],
    [102, 178, 204],
    [0, 114, 153],
    [76, 133, 153],
    [0, 95, 127],
    [63, 111, 127],
    [0, 57, 76],
    [38, 66, 76],
    [0, 127, 255],
    [127, 191, 255],
    [0, 102, 204],
    [102, 153, 204],
    [0, 76, 153],
    [76, 114, 153],
    [0, 63, 127],
    [63, 95, 127],
    [0, 38, 76],
    [38, 57, 76],
    [0, 63, 255],
    [127, 159, 255],
    [0, 51, 204],
    [102, 127, 204],
    [0, 38, 153],
    [76, 95, 153],
    [0, 31, 127],
    [63, 79, 127],
    [0, 19, 76],
    [38, 47, 76],
    [0, 0, 255],
    [127, 127, 255],
    [0, 0, 204],
    [102, 102, 204],
    [0, 0, 153],
    [76, 76, 153],
    [0, 0, 127],
    [63, 63, 127],
    [0, 0, 76],
    [38, 38, 76],
    [63, 0, 255],
    [159, 127, 255],
    [51, 0, 204],
    [127, 102, 204],
    [38, 0, 153],
    [95, 76, 153],
    [31, 0, 127],
    [79, 63, 127],
    [19, 0, 76],
    [47, 38, 76],
    [127, 0, 255],
    [191, 127, 255],
    [102, 0, 204],
    [153, 102, 204],
    [76, 0, 153],
    [114, 76, 153],
    [63, 0, 127],
    [95, 63, 127],
    [38, 0, 76],
    [57, 38, 76],
    [191, 0, 255],
    [223, 127, 255],
    [153, 0, 204],
    [178, 102, 204],
    [114, 0, 153],
    [133, 76, 153],
    [95, 0, 127],
    [111, 63, 127],
    [57, 0, 76],
    [66, 38, 76],
    [255, 0, 255],
    [255, 127, 255],
    [204, 0, 204],
    [204, 102, 204],
    [153, 0, 153],
    [153, 76, 153],
    [127, 0, 127],
    [127, 63, 127],
    [76, 0, 76],
    [76, 38, 76],
    [255, 0, 191],
    [255, 127, 223],
    [204, 0, 153],
    [204, 102, 178],
    [153, 0, 114],
    [153, 76, 133],
    [127, 0, 95],
    [127, 63, 111],
    [76, 0, 57],
    [76, 38, 66],
    [255, 0, 127],
    [255, 127, 191],
    [204, 0, 102],
    [204, 102, 153],
    [153, 0, 76],
    [153, 76, 114],
    [127, 0, 63],
    [127, 63, 95],
    [76, 0, 38],
    [76, 38, 57],
    [255, 0, 63],
    [255, 127, 159],
    [204, 0, 51],
    [204, 102, 127],
    [153, 0, 38],
    [153, 76, 95],
    [127, 0, 31],
    [127, 63, 79],
    [76, 0, 19],
    [76, 38, 47],
    // 250..255 greyscale ramp
    [51, 51, 51],    // 250
    [91, 91, 91],    // 251
    [132, 132, 132], // 252
    [173, 173, 173], // 253
    [214, 214, 214], // 254
    [255, 255, 255], // 255
];

/// Convert an ACI index (1..=255) to RGB. Index 7 maps to black on white paper.
pub fn aci_to_rgb(aci: i32) -> [u8; 3] {
    let idx = aci.unsigned_abs() as usize;
    if idx == 0 || idx >= 256 {
        [0, 0, 0]
    } else {
        ACI_PALETTE[idx]
    }
}

/// Unpack a DXF TrueColor 24-bit integer (group 420) to RGB.
pub fn true_color_to_rgb(tc: u32) -> [u8; 3] {
    [
        ((tc >> 16) & 0xff) as u8,
        ((tc >> 8) & 0xff) as u8,
        (tc & 0xff) as u8,
    ]
}

fn linear(channel: f64) -> f64 {
    let c = channel / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn luminance(rgb: [u8; 3]) -> f64 {
    0.2126 * linear(rgb[0] as f64) + 0.7152 * linear(rgb[1] as f64) + 0.0722 * linear(rgb[2] as f64)
}

pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// A near-neutral very light colour: a deliberate wash/tint, not dark-screen linework.
pub fn is_tint(rgb: [u8; 3]) -> bool {
    let max_c = rgb[0].max(rgb[1]).max(rgb[2]);
    let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
    (max_c - min_c) <= 16 && min_c >= 0xdc
}

/// Exact port of `render.py`'s `_paper_color` remapping for white paper.
pub fn paper_color(rgb: [u8; 3], mono: bool) -> [u8; 3] {
    if mono {
        return [0, 0, 0];
    }
    // Exact lookup table from render.py _PAPER_COLORS
    match rgb {
        [0xff, 0x00, 0x00] => return [0xcc, 0x22, 0x22], // ACI 1 red
        [0xff, 0xff, 0x00] => return [0x8a, 0x6a, 0x00], // ACI 2 yellow -> dark amber
        [0x00, 0xff, 0x00] => return [0x1a, 0x7f, 0x37], // ACI 3 green
        [0x00, 0xff, 0xff] => return [0x0e, 0x74, 0x90], // ACI 4 cyan -> teal
        [0x00, 0x00, 0xff] => return [0x1d, 0x4e, 0xd8], // ACI 5 blue
        [0xff, 0x00, 0xff] => return [0xa2, 0x1c, 0xaf], // ACI 6 magenta
        [0x80, 0x80, 0x80] => return [0x44, 0x4c, 0x5c], // ACI 8 dark grey
        [0xc0, 0xc0, 0xc0] => return [0x7b, 0x84, 0x94], // ACI 9 light grey
        [0xff, 0x7f, 0x00] => return [0xb4, 0x53, 0x09], // ACI 30 orange
        // Pure white linework (#ffffff) on white paper: keep tint check vs ezdxf behavior:
        // In ezdxf White background policy, ACI 7 is already black (#000000); ACI 255 (#ffffff) is a tint.
        _ => {}
    }

    if is_tint(rgb) || contrast(rgb, PAPER_RGB) >= MIN_CONTRAST {
        return rgb;
    }

    for k in [0.80, 0.65, 0.50, 0.40, 0.30, 0.20, 0.12, 0.06] {
        let cand = [
            ((rgb[0] as f64) * k).round().clamp(0.0, 255.0) as u8,
            ((rgb[1] as f64) * k).round().clamp(0.0, 255.0) as u8,
            ((rgb[2] as f64) * k).round().clamp(0.0, 255.0) as u8,
        ];
        if contrast(cand, PAPER_RGB) >= MIN_CONTRAST {
            return cand;
        }
    }
    [0, 0, 0]
}

pub fn rgb_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_color_matches_python_table_and_wcag() {
        assert_eq!(rgb_to_hex(paper_color([255, 255, 0], false)), "#8a6a00");
        assert_eq!(rgb_to_hex(paper_color([0, 255, 255], false)), "#0e7490");
        assert_eq!(rgb_to_hex(paper_color([0, 255, 0], false)), "#1a7f37");
        assert_eq!(rgb_to_hex(paper_color([255, 0, 0], false)), "#cc2222");
        assert_eq!(rgb_to_hex(paper_color([255, 127, 0], false)), "#b45309");
        // Mono always black
        assert_eq!(paper_color([255, 0, 0], true), [0, 0, 0]);
        // Tint preserved
        assert_eq!(paper_color([240, 242, 245], false), [240, 242, 245]);
        // Bright non-tint color darkened to contrast >= 4.0
        let light_yellow = paper_color([255, 255, 127], false);
        assert!(contrast(light_yellow, PAPER_RGB) >= MIN_CONTRAST);
    }
}
