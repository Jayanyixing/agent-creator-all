//! PDF content has its own token grammar. In particular, ID consumes *one*
//! separator. The following byte may itself be whitespace or a '%' pixel.
//! Keep opaque string/dictionary operands and binary image data away from
//! the operator scanner. Only geometry operands and resource names are used.
use super::Result;
use flate2::{Decompress, FlushDecompress, Status};

// Content operands are parsed directly. Storing coordinates in lopdf's
// Object::Real (f32) can erase sub-point changes before the CTM translates
// large survey coordinates back to the page.
pub(super) enum Operand {
    Number(f64),
    Name(Vec<u8>),
    EmptyArray,
    Other,
}

fn space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}
fn delimiter(b: u8) -> bool {
    space(b) || b"()<>[]{}/%".contains(&b)
}

// PDF ASCII85 has no opening marker. A final group of 2..4 digits
// encodes one fewer bytes. Never grow a buffer outside the caller's budget.
pub(super) fn ascii85(input: &[u8], mut append: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut bytes = input.iter().copied();
    let (mut value, mut digits) = (0u64, 0usize);
    let emit = |v: u64| {
        u32::try_from(v)
            .map(u32::to_be_bytes)
            .map_err(|_| "Overflow in PDF ASCII85 group")
    };
    while let Some(c) = bytes.next() {
        match c {
            b'!'..=b'u' => {
                value = value * 85 + (c - b'!') as u64;
                digits += 1;
                if digits == 5 {
                    append(&emit(value)?)?;
                    (value, digits) = (0, 0);
                }
            }
            b'z' if digits == 0 => append(&[0; 4])?,
            b'~' => {
                if bytes.next() != Some(b'>') || !bytes.all(space) || digits == 1 {
                    return Err("Invalid PDF ASCII85 end".into());
                }
                if digits > 1 {
                    for _ in digits..5 {
                        value = value * 85 + 84;
                    }
                    append(&emit(value)?[..digits - 1])?;
                }
                return Ok(());
            }
            _ if space(c) => {}
            _ => return Err("Invalid PDF ASCII85 byte".into()),
        }
    }
    Err("Truncated PDF ASCII85 stream".into())
}

pub(super) fn inflate(input: &[u8], mut append: impl FnMut(&[u8]) -> Result<()>) -> Result<usize> {
    let mut z = Decompress::new(true);
    let mut buf = [0u8; 16384];
    loop {
        let (i, j) = (z.total_in(), z.total_out());
        let status = z
            .decompress(&input[i as usize..], &mut buf, FlushDecompress::None)
            .map_err(|e| format!("Invalid PDF FlateDecode: {e}"))?;
        append(&buf[..(z.total_out() - j) as usize])?;
        if status == Status::StreamEnd {
            return Ok(z.total_in() as usize);
        }
        if z.total_in() == i && z.total_out() == j {
            return Err("Truncated PDF FlateDecode stream".into());
        }
    }
}

pub(super) fn name(raw: &[u8]) -> Result<Vec<u8>> {
    let mut s = &raw[1..];
    let mut result = Vec::with_capacity(s.len());
    while let Some((&b, tail)) = s.split_first() {
        if b == b'#' {
            let n = tail
                .get(..2)
                .and_then(|v| std::str::from_utf8(v).ok())
                .and_then(|v| u8::from_str_radix(v, 16).ok())
                .ok_or("Invalid PDF name escape")?;
            result.push(n);
            s = &tail[2..];
        } else {
            result.push(b);
            s = tail;
        }
    }
    Ok(result)
}

pub(super) struct Content<'a>(&'a [u8]);
impl<'a> Content<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(data)
    }
    fn whitespace(&mut self) {
        while let Some(&b) = self.0.first() {
            if b == b'%' {
                let end = self
                    .0
                    .iter()
                    .position(|b| matches!(b, b'\r' | b'\n'))
                    .unwrap_or(self.0.len());
                self.0 = &self.0[end..];
            } else if space(b) {
                self.0 = &self.0[1..];
            } else {
                break;
            }
        }
    }
    pub(super) fn token(&mut self, depth: u8) -> Result<Option<&'a [u8]>> {
        if depth > 64 {
            return Err("PDF content nesting limit exceeded".into());
        }
        self.whitespace();
        let s = self.0;
        let Some((&b, tail)) = s.split_first() else {
            return Ok(None);
        };
        match b {
            b'(' => {
                let mut balance = 1;
                let mut i = 1;
                while balance > 0 {
                    match s.get(i).ok_or("Unclosed PDF literal string")? {
                        b'\\' => i += 1,
                        b'(' => balance += 1,
                        b')' => balance -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                self.0 = &s[i..];
            }
            b'<' if !s.starts_with(b"<<") => {
                let end = tail
                    .iter()
                    .position(|&c| c == b'>')
                    .ok_or("Unclosed PDF hex string")?;
                self.0 = &tail[end + 1..];
            }
            b'<' | b'[' => {
                let close: &[u8] = if b == b'<' { b">>" } else { b"]" };
                self.0 = &s[close.len()..];
                loop {
                    self.whitespace();
                    if let Some(rest) = self.0.strip_prefix(close) {
                        self.0 = rest;
                        break;
                    }
                    self.token(depth + 1)?
                        .ok_or("Unclosed composite PDF operand")?;
                }
            }
            b')' | b']' | b'>' | b'{' | b'}' => return Err("Unmatched PDF delimiter".into()),
            _ => {
                let len = tail
                    .iter()
                    .position(|&c| delimiter(c))
                    .unwrap_or(tail.len());
                self.0 = &tail[len..];
            }
        }
        Ok(Some(&s[..s.len() - self.0.len()]))
    }

    pub fn operation(
        &mut self,
        args: &mut Vec<Operand>,
        budget: &mut usize,
    ) -> Result<Option<&'a str>> {
        args.clear();
        while let Some(t) = self.token(0)? {
            if args.len() > 4096 {
                return Err("PDF operand limit exceeded".into());
            }
            let operand = match t[0] {
                b'/' => Operand::Name(name(t)?),
                b'(' | b'<' => Operand::Other,
                b'[' => {
                    // Geometry never consumes array contents; a dash pattern
                    // only needs to distinguish a solid [] from a nonempty list.
                    let mut inner = Self(&t[1..t.len() - 1]);
                    inner.whitespace();
                    if inner.0.is_empty() {
                        Operand::EmptyArray
                    } else {
                        Operand::Other
                    }
                }
                b'0'..=b'9' | b'.' | b'+' | b'-' => {
                    let n = std::str::from_utf8(t).map_err(|_| "Invalid PDF number")?;
                    let x = n.parse::<f64>().map_err(|_| "Invalid PDF real operand")?;
                    if !x.is_finite() {
                        return Err("Non-finite PDF operand".into());
                    }
                    Operand::Number(x)
                }
                _ if matches!(t, b"null" | b"false" | b"true") => Operand::Other,
                _ => {
                    let op = std::str::from_utf8(t).map_err(|_| "Invalid PDF content operator")?;
                    if op == "BI" {
                        if !args.is_empty() {
                            return Err("Unexpected operands before inline image".into());
                        }
                        self.image(budget)?;
                    }
                    return Ok(Some(op));
                }
            };
            args.push(operand);
        }
        if args.is_empty() {
            Ok(None)
        } else {
            Err("Trailing PDF operands without an operator".into())
        }
    }

    fn image(&mut self, budget: &mut usize) -> Result<()> {
        let mut image = Image::default();
        for _ in 0..256 {
            let key = self.token(0)?.ok_or("Missing inline image ID")?;
            if key == b"ID" {
                let first = *self.0.first().ok_or("Missing inline image data")?;
                if !space(first) {
                    return Err("Missing separator after inline image ID".into());
                }
                let bytes = &self.0[if self.0.starts_with(b"\r\n") { 2 } else { 1 }..];
                let end = image.payload_len(bytes, budget)?;
                self.0 = bytes.get(end..).ok_or("Truncated inline image")?;
                if !self.0.first().is_some_and(|&x| space(x)) || self.token(0)? != Some(b"EI") {
                    return Err("Missing inline image EI at the data boundary".into());
                }
                return Ok(());
            }
            if !key.starts_with(b"/") {
                return Err("Invalid inline image dictionary key".into());
            }
            let v = self.token(0)?.ok_or("Incomplete inline image dictionary")?;
            image.set(key, v)?;
        }
        Err("Inline image dictionary limit exceeded".into())
    }
}

#[derive(Default)]
struct Image<'a> {
    w: Option<usize>,
    h: Option<usize>,
    bits: Option<usize>,
    channels: Option<usize>,
    mask: bool,
    filter: Option<&'a [u8]>,
    length: Option<usize>,
}
impl<'a> Image<'a> {
    fn set(&mut self, key: &[u8], value: &'a [u8]) -> Result<()> {
        let uint = || std::str::from_utf8(value).ok()?.parse::<usize>().ok();
        let first = || {
            if value.starts_with(b"[") {
                Content::new(&value[1..value.len() - 1]).token(0)
            } else {
                Ok(Some(value))
            }
        };
        match key {
            b"/Width" | b"/W" => self.w = uint(),
            b"/Height" | b"/H" => self.h = uint(),
            b"/BitsPerComponent" | b"/BPC" => self.bits = uint(),
            b"/ImageMask" | b"/IM" => self.mask = value == b"true",
            b"/Length" | b"/L" => self.length = uint(),
            b"/Filter" | b"/F" => self.filter = first()?,
            b"/ColorSpace" | b"/CS" => {
                self.channels = Some(match first()? {
                    Some(b"/DeviceGray" | b"/G" | b"/I" | b"/Indexed") => 1,
                    Some(b"/DeviceRGB" | b"/RGB") => 3,
                    Some(b"/DeviceCMYK" | b"/CMYK") => 4,
                    _ => 0,
                })
            }
            _ => {}
        }
        Ok(())
    }
    fn payload_len(&self, data: &[u8], budget: &mut usize) -> Result<usize> {
        // End markers can occur inside binary data. Prefer explicit byte
        // counts, row padding, or the actual compressed stream boundary.
        match self.filter {
            Some(b"/FlateDecode" | b"/Fl") => {
                return inflate(data, |block| {
                    *budget = budget
                        .checked_sub(block.len())
                        .ok_or("PDF decoded stream limit exceeded")?;
                    Ok(())
                })
            }
            Some(b"/ASCIIHexDecode" | b"/AHx") => {
                return data
                    .iter()
                    .position(|&c| c == b'>')
                    .map(|n| n + 1)
                    .ok_or_else(|| "Unterminated inline hex image".into())
            }
            Some(b"/ASCII85Decode" | b"/A85") => {
                return data
                    .windows(2)
                    .position(|w| w == b"~>")
                    .map(|n| n + 2)
                    .ok_or_else(|| "Unterminated inline ASCII85 image".into())
            }
            _ => {}
        }
        if let Some(n) = self.length {
            return Ok(n);
        }
        if self.filter.is_none() {
            // Some monochrome writers omit CS. Confirm the computed length
            // against the following EI instead of consuming a guessed token.
            let channels = if self.mask {
                1
            } else {
                self.channels.unwrap_or(1)
            };
            let bits = if self.mask { Some(1) } else { self.bits };
            if let (Some(w), Some(h), Some(b)) = (self.w, self.h, bits) {
                if channels > 0 && w > 0 && h > 0 && matches!(b, 1 | 2 | 4 | 8 | 16) {
                    return w
                        .checked_mul(channels)
                        .and_then(|v| v.checked_mul(b))
                        .and_then(|v| v.div_ceil(8).checked_mul(h))
                        .ok_or_else(|| "Inline image dimensions overflow".into());
                }
            }
        }
        // Unknown encodings may only be skipped if the delimiter is unique.
        // Do not turn pixels into drawing commands on an ambiguous boundary.
        let mut candidates = data.windows(3).enumerate().filter(|(i, s)| {
            space(s[0]) && &s[1..] == b"EI" && data.get(i + 3).is_none_or(|&b| delimiter(b))
        });
        let (n, _) = candidates.next().ok_or("Missing inline image EI")?;
        if candidates.next().is_some() {
            return Err("Ambiguous inline image boundary".into());
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn commands(data: &[u8]) -> Result<Vec<&str>> {
        let mut input = Content::new(data);
        let mut args = vec![];
        let mut out = vec![];
        let mut budget = 10000;
        while let Some(op) = input.operation(&mut args, &mut budget)? {
            out.push(op)
        }
        Ok(out)
    }
    #[test]
    fn ascii85_checks_groups_and_terminator() {
        let decode = |src: &[u8]| -> Result<Vec<u8>> {
            let mut dst = Vec::new();
            ascii85(src, |s| {
                dst.extend_from_slice(s);
                Ok(())
            })?;
            Ok(dst)
        };
        assert_eq!(decode(b"z\r\n 87cUR DZ~>\n").unwrap(), b"\0\0\0\0Hello");
        for bad in [&b"!!!"[..], b"!~>", b"!z~>", b"uuuuu~>", b"~>!"] {
            assert!(decode(bad).is_err());
        }
    }

    #[test]
    fn comments_pdf_whitespace_and_literals() {
        assert_eq!(
            commands(b"% BI\n 20 %eol\r\n 3\x0cm\0 1 2 l S % end").unwrap(),
            ["m", "l", "S"]
        );
        assert_eq!(
            commands(br"BT (a % BI \( () \) EI) Tj [(BI) <4549>] TJ ET /BI Do").unwrap(),
            ["BT", "Tj", "TJ", "ET", "Do"]
        );
    }
    #[test]
    fn flate_inline_uses_its_exact_stream_end_and_a_shared_budget() {
        use std::io::Write;
        let pixels = b"\0 EI 1 2 m 3 4 l S ";
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(pixels).unwrap();
        let mut stream =
            format!("BI /W {} /H 1 /BPC 8 /CS /G /F /Fl ID ", pixels.len()).into_bytes();
        stream.extend(encoder.finish().unwrap());
        stream.extend_from_slice(b" EI 10 20 m 30 40 l S");
        assert_eq!(commands(&stream).unwrap(), ["BI", "m", "l", "S"]);
        let mut budget = pixels.len() - 1;
        let error = Content::new(&stream)
            .operation(&mut vec![], &mut budget)
            .unwrap_err();
        assert!(error.contains("limit exceeded"));
    }
    #[test]
    fn image_bytes_never_become_operators() {
        let bytes = b" EI 1 2 m 3 4 l S % BI ";
        let mut stream = format!("q BI /W {} /H 1 /CS /G /BPC 8 ID ", bytes.len()).into_bytes();
        stream.extend_from_slice(bytes);
        stream.extend_from_slice(b" EI Q 0 0 m 1 1 l S");
        assert_eq!(commands(&stream).unwrap(), ["q", "BI", "Q", "m", "l", "S"]);
        for data in [
            &b"BI /W 1 /H 1 /BPC 8 ID \xff EI"[..],
            b"BI /W 1 /H 1 /CS /G /BPC 8 ID \n EI",
        ] {
            assert_eq!(commands(data).unwrap(), ["BI"]);
        }
    }
    #[test]
    fn incomplete_images_and_unbalanced_operands_fail_closed() {
        for bad in [
            &b"BI /W 1 /H 1 /BPC 8 ID \xff"[..],
            b"BI /W 123 /H 1 /BPC 8 ID x EI",
            b"BI /F /Fl ID junk EI",
            b"BI /W 18446744073709551615 /H 2 /BPC 16 ID z EI",
            b"BI /W",
            b"(unclosed",
            b"1 2",
        ] {
            assert!(commands(bad).is_err());
        }
    }
}
