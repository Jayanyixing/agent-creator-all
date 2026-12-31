//! Read PDF structure without lopdf's eager, unbounded load_mem decompression.
//! Keep lopdf's indirect-object parser, but supply only plain, budgeted bytes
//! to its cross-reference and object-stream decoders.
use super::{content::inflate, precision::Decimals, Result};
use lopdf::{
    xref::{decode_xref_stream, Xref, XrefEntry, XrefType},
    Dictionary, Document, Object, ObjectId, ObjectStream, Reader, Stream,
};
use std::collections::HashSet;

fn error(e: impl std::fmt::Display) -> String {
    format!("PDF structure: {e}")
}

fn reader(buffer: &[u8]) -> Reader<'_> {
    Reader {
        buffer,
        document: Document::new(),
        encryption_state: None,
        raw_objects: Default::default(),
    }
}

const MAX_OBJECT_NESTING: usize = 128;

fn is_pdf_delim(b: u8) -> bool {
    space(b)
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

/// Non-recursive pre-scan of PDF object syntax to prevent `lopdf`'s recursive
/// parser from overflowing the stack on maliciously nested arrays/dictionaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectEnd {
    EndObj,
    Stream(usize),
    Eof,
}

fn check_object_nesting(
    bytes: &[u8],
    stop_at_object_end: bool,
    require_balanced: bool,
) -> Result<ObjectEnd> {
    let mut i = 0usize;
    let mut depth = 0usize;
    let n = bytes.len();
    while i < n {
        let b = bytes[i];
        if b == b'%' {
            i += 1;
            while i < n && !matches!(bytes[i], b'\r' | b'\n') {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let mut paren = 1usize;
            i += 1;
            while i < n && paren > 0 {
                match bytes[i] {
                    b'\\' => i = (i + 2).min(n),
                    b'(' => {
                        paren += 1;
                        i += 1;
                    }
                    b')' => {
                        paren -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            if paren > 0 {
                return Err("Unterminated PDF literal string".into());
            }
            continue;
        }
        if b == b'<' {
            if i + 1 < n && bytes[i + 1] == b'<' {
                depth += 1;
                if depth > MAX_OBJECT_NESTING {
                    return Err("PDF object nesting limit exceeded".into());
                }
                i += 2;
            } else {
                // Hex string <...>
                i += 1;
                let mut closed = false;
                while i < n {
                    if bytes[i] == b'>' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return Err("Unterminated PDF hex string".into());
                }
            }
            continue;
        }
        if b == b'>' && i + 1 < n && bytes[i + 1] == b'>' {
            depth = depth.saturating_sub(1);
            i += 2;
            continue;
        }
        if b == b'[' {
            depth += 1;
            if depth > MAX_OBJECT_NESTING {
                return Err("PDF object nesting limit exceeded".into());
            }
            i += 1;
            continue;
        }
        if b == b']' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if stop_at_object_end
            && depth == 0
            && (i == 0 || (is_pdf_delim(bytes[i - 1]) && bytes[i - 1] != b'/'))
        {
            for kw in [&b"endobj"[..], &b"stream"[..]] {
                let end = i + kw.len();
                if bytes.get(i..end) == Some(kw) && (end == n || is_pdf_delim(bytes[end])) {
                    return Ok(if kw == b"stream" {
                        ObjectEnd::Stream(i)
                    } else {
                        ObjectEnd::EndObj
                    });
                }
            }
        }
        i += 1;
    }
    if require_balanced && depth != 0 {
        return Err("Unbalanced PDF object delimiters".into());
    }
    Ok(ObjectEnd::Eof)
}

// Read one indirect object without loading the document's other streams.
fn object_at(data: &[u8], id: ObjectId, offset: u32) -> Result<Object> {
    let slice = data
        .get(offset as usize..)
        .ok_or("Invalid PDF object offset")?;
    check_object_nesting(slice, true, false)?;
    let mut r = reader(data);
    r.document.reference_table.insert(
        id.0,
        XrefEntry::Normal {
            offset,
            generation: id.1,
        },
    );
    r.get_object(id, &mut HashSet::new()).map_err(error)
}

fn space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn skip(bytes: &mut &[u8]) {
    while let Some(&b) = bytes.first() {
        if space(b) {
            *bytes = &bytes[1..];
        } else if b == b'%' {
            let end = bytes
                .iter()
                .position(|c| matches!(c, b'\r' | b'\n'))
                .unwrap_or(bytes.len());
            *bytes = &bytes[end..];
        } else {
            break;
        }
    }
}

fn uint(bytes: &mut &[u8]) -> Result<u32> {
    skip(bytes);
    let length = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
    let (num, rest) = bytes.split_at(length);
    *bytes = rest;
    std::str::from_utf8(num)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Invalid PDF xref number".to_string())
}

fn trailer(bytes: &[u8]) -> Result<Dictionary> {
    // Feed a dictionary to the public indirect-object parser. Grow only for
    // unusual trailers, not for every older revision in an incremental PDF.
    let mut len = bytes.len().min(1024);
    loop {
        let mut object = Vec::from(&b"0 0 obj\n"[..]);
        object.extend_from_slice(&bytes[..len]);
        if let Ok(Object::Dictionary(dict)) = object_at(&object, (0, 0), 0) {
            return Ok(dict);
        }
        if len == bytes.len() {
            return Err("Invalid PDF trailer".into());
        }
        len = bytes.len().min(len.saturating_mul(2));
    }
}

const MAX_XREF_ENTRIES: usize = 500_000;

fn debit_xref_entries(remaining: &mut usize, n: usize) -> Result<()> {
    *remaining = remaining
        .checked_sub(n)
        .ok_or("PDF cross-reference entry limit exceeded")?;
    Ok(())
}

fn classic(mut bytes: &[u8], xref_budget: &mut usize) -> Result<(Xref, Dictionary)> {
    let mut refs = Xref::new(0, XrefType::CrossReferenceTable);
    loop {
        skip(&mut bytes);
        if let Some(dict) = bytes.strip_prefix(b"trailer") {
            let d = trailer(dict)?;
            refs.size = integer(&d, b"Size")?;
            return Ok((refs, d));
        }
        let start = uint(&mut bytes)?;
        let count = uint(&mut bytes)?;
        debit_xref_entries(xref_budget, count as usize)?;
        let end = start.checked_add(count).ok_or("Invalid PDF xref range")?;
        for num in start..end {
            let offset = uint(&mut bytes)?;
            let generation = uint(&mut bytes)?;
            skip(&mut bytes);
            let entry = match bytes.first() {
                Some(b'n') => XrefEntry::Normal {
                    offset,
                    generation: generation.try_into().map_err(|_| "Invalid generation")?,
                },
                Some(b'f') => XrefEntry::Free,
                _ => return Err("Invalid PDF xref entry".into()),
            };
            bytes = &bytes[1..];
            refs.insert(num, entry);
        }
    }
}

fn integer(d: &Dictionary, k: &[u8]) -> Result<u32> {
    d.get(k)
        .and_then(Object::as_i64)
        .map_err(error)?
        .try_into()
        .map_err(|_| "Invalid PDF structural field".into())
}

fn debit(budget: &mut usize, n: usize) -> Result<()> {
    *budget = budget
        .checked_sub(n)
        .ok_or("PDF decoded stream limit exceeded (including ObjStm and XRef)")?;
    Ok(())
}

// A PDF with one filter can use a name or a one-element array. For
// ordinary streams and object streams both forms can be indirect.
pub(super) fn parameter<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>> {
    if !dict.has(key) {
        return Ok(None);
    }
    let obj = match dict.get_deref(key, doc).map_err(error)? {
        Object::Array(values) if values.len() == 1 => doc.dereference(&values[0]).map_err(error)?.1,
        Object::Array(values) if values.is_empty() => return Ok(None),
        Object::Array(_) => return Err("Unsupported PDF filter chain".into()),
        value => value,
    };
    Ok((!matches!(obj, Object::Null)).then_some(obj))
}

pub(super) fn flate(doc: &Document, dict: &Dictionary) -> Result<bool> {
    match parameter(doc, dict, b"Filter")? {
        None => Ok(false),
        Some(Object::Name(name)) if matches!(name.as_slice(), b"FlateDecode" | b"Fl") => Ok(true),
        _ => Err("Unsupported PDF stream filter".into()),
    }
}

fn decode(s: &mut Stream, budget: &mut usize, doc: &Document) -> Result<()> {
    if s.start_position.is_some() {
        return Err("Unresolved structural stream length".into());
    }
    if !flate(doc, &s.dict)? {
        s.dict.remove(b"Filter");
        return debit(budget, s.content.len());
    }
    let mut bytes = Vec::new();
    inflate(&s.content, |chunk| {
        debit(budget, chunk.len())?;
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    // Cross-reference streams commonly use PNG row prediction (Predictor 12).
    if let Some(p) = parameter(doc, &s.dict, b"DecodeParms")? {
        let dict = p.as_dict().map_err(error)?;
        let value = |k: &[u8], default: u32| {
            if dict.has(k) {
                integer(dict, k)
            } else {
                Ok(default)
            }
        };
        match value(b"Predictor", 1)? {
            1 => {}
            10..=15 => {
                let bits = value(b"BitsPerComponent", 8)? as usize;
                let channels = value(b"Colors", 1)? as usize;
                let cols = value(b"Columns", 1)? as usize;
                let pixel = bits
                    .checked_mul(channels)
                    .ok_or("Invalid PDF predictor")?
                    .div_ceil(8);
                let row = cols
                    .checked_mul(pixel)
                    .filter(|n| *n > 0 && *n < bytes.len())
                    .ok_or("Invalid PDF predictor row")?;
                if !bytes.len().is_multiple_of(row + 1)
                    || bytes.chunks_exact(row + 1).any(|r| r[0] > 4)
                {
                    return Err("Invalid PDF predictor data".into());
                }
                bytes = lopdf::filters::png::decode_frame(&bytes, pixel, cols).map_err(error)?;
            }
            _ => return Err("Unsupported structural PDF predictor".into()),
        }
    }
    s.set_plain_content(bytes);
    Ok(())
}

fn xref_stream(
    data: &[u8],
    offset: u32,
    budget: &mut usize,
    xref_budget: &mut usize,
) -> Result<(Xref, Dictionary)> {
    let mut input = data
        .get(offset as usize..)
        .ok_or("Invalid cross-reference offset")?;
    let id = (
        uint(&mut input)?,
        uint(&mut input)?
            .try_into()
            .map_err(|_| "Invalid xref generation")?,
    );
    let Object::Stream(mut s) = object_at(data, id, offset)? else {
        return Err("Expected PDF XRef stream".into());
    };
    // Some incremental writers omit Type. Only follow xref offsets from
    // startxref, Prev or XRefStm and validate the row structure either way.
    if s.dict.has(b"Type") && !s.dict.has_type(b"XRef") {
        return Err("Invalid PDF XRef type".into());
    }
    decode(&mut s, budget, &Document::new())?;
    let widths = s.dict.get(b"W").and_then(Object::as_array).map_err(error)?;
    if widths.len() != 3 {
        return Err("Invalid PDF XRef widths".into());
    }
    let mut width = 0;
    for v in widths {
        let w = v.as_i64().map_err(error)?;
        if !(0..=8).contains(&w) {
            return Err("Invalid PDF XRef field width".into());
        }
        width += w as usize;
    }
    let mut rows = 0usize;
    if let Ok(index) = s.dict.get(b"Index") {
        let a = index.as_array().map_err(error)?;
        if !a.len().is_multiple_of(2) {
            return Err("Invalid PDF XRef index".into());
        }
        for pair in a.as_chunks::<2>().0 {
            let first = pair[0].as_i64().map_err(error)?;
            let count = pair[1].as_i64().map_err(error)?;
            if first < 0
                || count < 0
                || first
                    .checked_add(count)
                    .is_none_or(|end| end > u32::MAX as i64)
            {
                return Err("Invalid PDF XRef object range".into());
            }
            rows = rows
                .checked_add(count as usize)
                .ok_or("Invalid PDF XRef count")?;
        }
    } else {
        rows = integer(&s.dict, b"Size")? as usize;
    }
    if width == 0 || rows > s.content.len() / width {
        return Err("Invalid PDF XRef data length".into());
    }
    debit_xref_entries(xref_budget, rows)?;
    decode_xref_stream(s).map_err(error)
}

fn sections(data: &[u8], budget: &mut usize) -> Result<Document> {
    let mut doc = Document::new();
    let mut xref_budget = MAX_XREF_ENTRIES;
    let start = data
        .windows(9)
        .rposition(|w| w == b"startxref")
        .ok_or("Missing PDF startxref")?;
    let first = uint(&mut &data[start + 9..])?;
    doc.xref_start = first as usize;
    let mut seen = HashSet::new();
    let mut current = Some(first);
    while let Some(offset) = current {
        if !seen.insert(offset) {
            return Err("PDF cross-reference cycle".into());
        }
        let mut input = data
            .get(offset as usize..)
            .ok_or("Invalid PDF cross-reference offset")?;
        skip(&mut input);
        let (mut refs, d) = if let Some(table) = input.strip_prefix(b"xref") {
            classic(table, &mut xref_budget)?
        } else {
            xref_stream(data, offset, budget, &mut xref_budget)?
        };
        if d.has(b"Encrypt") {
            return Err("Encrypted PDF requires manual review".into());
        }
        // A hybrid reference stream takes precedence over placeholders
        // in its own revision. Newer revisions take precedence over older ones.
        if d.has(b"XRefStm") {
            let hybrid = integer(&d, b"XRefStm")?;
            if !seen.insert(hybrid) {
                return Err("PDF cross-reference cycle".into());
            }
            let (supplement, _) = xref_stream(data, hybrid, budget, &mut xref_budget)?;
            refs.entries.extend(supplement.entries);
        }
        current = if d.has(b"Prev") {
            Some(integer(&d, b"Prev")?)
        } else {
            None
        };
        if offset == first {
            doc.reference_table = refs;
            doc.trailer = d;
        } else {
            doc.reference_table.merge(refs);
            if !doc.trailer.has(b"Root") && d.has(b"Root") {
                doc.trailer
                    .set("Root", d.get(b"Root").map_err(error)?.clone());
            }
        }
    }
    doc.max_id = doc.reference_table.max_id();
    Ok(doc)
}

pub(super) fn load(data: &[u8], budget: &mut usize) -> Result<(Document, Decimals)> {
    let mut decimals = Decimals::default();
    let mut r = reader(data);
    r.document = sections(data, budget)?;
    let mut containers = Vec::new();
    let mut pending: Vec<(ObjectId, usize, usize)> = Vec::new();
    let mut raw_stream_budget = *budget;

    // Sort all Normal entries by byte offset so we can enforce non-overlapping
    // byte slots AND pre-scan EVERY Normal object before calling `r.get_object`.
    let mut ordered: Vec<(u32, u16, usize)> = r
        .document
        .reference_table
        .entries
        .iter()
        .filter_map(|(&num, entry)| match entry {
            XrefEntry::Normal { generation, offset } => Some((num, *generation, *offset as usize)),
            _ => None,
        })
        .collect();
    ordered.sort_by_key(|&(_, _, off)| off);
    for w in ordered.windows(2) {
        if w[0].2 == w[1].2 {
            return Err("Overlapping PDF object offsets".into());
        }
    }

    let mut non_stream_entries = Vec::new();
    let mut stream_entries = Vec::new();
    for (idx, &(num, generation, offset)) in ordered.iter().enumerate() {
        let next_offset = ordered.get(idx + 1).map(|t| t.2).unwrap_or(data.len());
        let slot = data
            .get(offset..next_offset)
            .ok_or("Invalid PDF object offset")?;
        match check_object_nesting(slot, true, false)? {
            ObjectEnd::Stream(stream_rel) => {
                // Stream data must close within its own non-overlapping slot before the next object.
                if !slot[stream_rel..].windows(9).any(|w| w == b"endstream") {
                    return Err("Overlapping or truncated PDF stream".into());
                }
                stream_entries.push((num, generation, offset, next_offset, stream_rel));
            }
            ObjectEnd::EndObj => {
                non_stream_entries.push((num, generation, offset));
            }
            ObjectEnd::Eof => {
                return Err("Overlapping or truncated PDF object".into());
            }
        }
    }

    // Pass 1: load all non-stream Normal objects (including indirect /Length integers).
    for (num, generation, offset) in non_stream_entries {
        let id = (num, generation);
        let obj = r.get_object(id, &mut HashSet::new()).map_err(error)?;
        if matches!(obj, Object::Stream(_)) {
            return Err("Overlapping or truncated PDF stream".into());
        }
        decimals.capture(id, &obj, &data[offset..], true)?;
        r.document.objects.insert(id, obj);
    }

    // Pass 2: validate each stream's /Length against its non-overlapping byte slot
    // and raw_stream_budget BEFORE invoking `r.get_object` (preventing overlapping
    // stream memory amplification).
    for (num, generation, offset, next_offset, stream_rel) in stream_entries {
        let id = (num, generation);
        let mut header_buf = Vec::with_capacity(stream_rel + 8);
        header_buf.extend_from_slice(&data[offset..offset + stream_rel]);
        header_buf.extend_from_slice(b"\nendobj");
        let header_dict = match object_at(&header_buf, id, 0)? {
            Object::Dictionary(d) => d,
            _ => return Err("Invalid PDF stream header dictionary".into()),
        };
        let mut data_start = offset + stream_rel + 6;
        if data.get(data_start..data_start + 2) == Some(b"\r\n") {
            data_start += 2;
        } else if matches!(data.get(data_start), Some(b'\n' | b'\r')) {
            data_start += 1;
        }
        let max_slot_len = next_offset.saturating_sub(data_start);
        match header_dict.get(b"Length") {
            Ok(Object::Integer(n)) => {
                let len = usize::try_from(*n).map_err(|_| "Invalid PDF stream size")?;
                if len > max_slot_len {
                    return Err("Overlapping or truncated PDF stream".into());
                }
                debit(&mut raw_stream_budget, len)?;
            }
            Ok(Object::Reference(len_id)) => {
                if let Some(len_obj) = r.document.objects.get(len_id) {
                    let n = len_obj.as_i64().map_err(error)?;
                    let len = usize::try_from(n).map_err(|_| "Invalid PDF stream size")?;
                    if len > max_slot_len {
                        return Err("Overlapping or truncated PDF stream".into());
                    }
                    debit(&mut raw_stream_budget, len)?;
                } else if matches!(
                    r.document.reference_table.get(len_id.0),
                    Some(XrefEntry::Compressed { .. })
                ) {
                    // Compressed /Length is resolved in the `pending` pass after ObjStm unpacking.
                } else {
                    // Reject stream-to-stream /Length chains or missing targets before calling
                    // `lopdf::Reader::get_object` so recursive stream resolution cannot overflow stack.
                    return Err("Invalid or chained indirect PDF stream /Length".into());
                }
            }
            Ok(_) => return Err("Invalid PDF stream /Length type".into()),
            Err(_) => {
                debit(&mut raw_stream_budget, max_slot_len)?;
            }
        }

        let obj = r.get_object(id, &mut HashSet::new()).map_err(error)?;
        if let Object::Stream(s) = &obj {
            if s.content.len() > max_slot_len {
                return Err("Overlapping or truncated PDF stream".into());
            }
            if s.dict.has_type(b"ObjStm") {
                containers.push(id);
            }
            if let Some(pos) = s.start_position {
                pending.push((id, pos, next_offset));
            }
        }
        decimals.capture(id, &obj, &data[offset..], true)?;
        r.document.objects.insert(id, obj);
    }
    let mut doc = r.document;
    for id in containers {
        let mut stream = doc.objects.remove(&id).ok_or("Missing PDF object stream")?;
        let s = stream.as_stream_mut().map_err(error)?;
        decode(s, budget, &doc)?;
        let first = integer(&s.dict, b"First")? as usize;
        let count = integer(&s.dict, b"N")? as usize;
        if first > s.content.len() || count > first / 2 {
            return Err("Invalid PDF object stream index".into());
        }
        // Strictly validate ObjStm index bytes to match `lopdf::ObjectStream::new`
        // tokenization 1-to-1: only ASCII digits and ASCII whitespace allowed,
        // and token count must be exactly `2 * count` (no hidden/extra pairs,
        // no `%` comments, no NUL, no Unicode whitespace).
        let index_bytes = &s.content[..first];
        if !index_bytes
            .iter()
            .all(|&b| b.is_ascii_digit() || matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c'))
        {
            return Err("Invalid PDF object stream index".into());
        }
        let index_str =
            std::str::from_utf8(index_bytes).map_err(|_| "Invalid PDF object stream index")?;
        let tokens: Vec<&str> = index_str.split_whitespace().collect();
        if tokens.len() != count.saturating_mul(2) {
            return Err("Invalid PDF object stream index".into());
        }
        let mut members = Vec::with_capacity(count);
        let mut unique_starts = Vec::with_capacity(count);
        let mut seen_objs = HashSet::with_capacity(count);
        for pair in tokens.as_chunks::<2>().0 {
            let obj_num: u32 = pair[0]
                .parse()
                .map_err(|_| "Invalid PDF object stream index")?;
            if !seen_objs.insert(obj_num) {
                return Err("Duplicate object in PDF object stream".into());
            }
            let offset: usize = pair[1]
                .parse()
                .map_err(|_| "Invalid PDF object stream index")?;
            let start = first
                .checked_add(offset)
                .ok_or("Invalid compressed object offset")?;
            if start >= s.content.len() {
                return Err("Invalid compressed object offset".into());
            }
            members.push(((obj_num, 0), start));
            unique_starts.push(start);
        }
        unique_starts.sort_unstable();
        if unique_starts.windows(2).any(|w| w[0] == w[1]) {
            return Err("Overlapping offsets in PDF object stream".into());
        }
        for (idx, &start) in unique_starts.iter().enumerate() {
            let end = unique_starts
                .get(idx + 1)
                .copied()
                .unwrap_or(s.content.len());
            let mut probe = &s.content[start..end];
            skip(&mut probe);
            if probe.is_empty() {
                return Err("Empty object slice in PDF object stream".into());
            }
            check_object_nesting(&s.content[start..end], false, true)?;
        }
        // set_plain_content stripped the filter, so this parses already
        // bounded data and cannot start a second decompressor.
        let mut objects = ObjectStream::new(s).map_err(error)?.objects;
        for (member, start) in members {
            if matches!(
                doc.reference_table.get(member.0),
                Some(XrefEntry::Compressed { container, .. }) if *container == id.0
            ) {
                let obj = objects
                    .remove(&member)
                    .ok_or("Missing PDF object stream member")?;
                let source = s
                    .content
                    .get(start..)
                    .ok_or("Invalid compressed object offset")?;
                decimals.capture(member, &obj, source, false)?;
                doc.objects.insert(member, obj);
            }
        }
    }
    for (id, pos, next_offset) in pending {
        let len = doc
            .get_object(id)
            .and_then(Object::as_stream)
            .and_then(|s| s.dict.get_deref(b"Length", &doc))
            .and_then(Object::as_i64)
            .map_err(error)?;
        let len_usize: usize = len.try_into().map_err(|_| "Invalid PDF stream size")?;
        let end = pos
            .checked_add(len_usize)
            .ok_or("Invalid PDF stream size")?;
        if end > next_offset {
            return Err("Overlapping or truncated PDF stream".into());
        }
        debit(&mut raw_stream_budget, len_usize)?;
        let bytes = data.get(pos..end).ok_or("Truncated PDF stream")?;
        doc.get_object_mut(id)
            .and_then(Object::as_stream_mut)
            .map_err(error)?
            .set_content(bytes.to_vec());
    }
    Ok((doc, decimals))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    fn compressed(kind: &str, data: &[u8]) -> Stream {
        let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
        zip.write_all(data).unwrap();
        let mut dict = Dictionary::new();
        dict.set("Type", Object::Name(kind.as_bytes().to_vec()));
        dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        Stream::new(dict, zip.finish().unwrap())
    }

    #[test]
    fn structural_decode_debits_before_publish_and_shares_the_limit() {
        let payload = vec![b' '; 32_768];
        let mut first = compressed("XRef", &payload);
        let mut second = compressed("ObjStm", &payload);
        let encoded = second.content.clone();
        let mut budget = 2 * payload.len() - 1;
        decode(&mut first, &mut budget, &Document::new()).unwrap();
        assert_eq!(first.content, payload);
        assert!(!first.is_compressed());
        assert_eq!(budget, payload.len() - 1);
        assert!(decode(&mut second, &mut budget, &Document::new())
            .unwrap_err()
            .contains("limit"));
        assert_eq!(second.content, encoded);
        assert!(second.is_compressed());
    }

    #[test]
    fn indirect_object_stream_filter_is_also_budgeted() {
        let mut doc = Document::new();
        let filter = doc.add_object(Object::Name(b"FlateDecode".to_vec()));
        let mut s = compressed("ObjStm", b"3 0 (test)");
        s.dict
            .set("Filter", Object::Array(vec![Object::Reference(filter)]));
        let mut budget = 9;
        assert!(decode(&mut s, &mut budget, &doc)
            .unwrap_err()
            .contains("limit"));
    }

    #[test]
    fn exact_budget_and_predictor_are_checked_on_decoded_bytes() {
        let mut s = compressed("XRef", &[2, 0, 1, 2, 1, 2]);
        let mut parms = Dictionary::new();
        parms.set("Predictor", 12);
        parms.set("Columns", 2);
        s.dict.set("DecodeParms", parms);
        let mut budget = 6;
        decode(&mut s, &mut budget, &Document::new()).unwrap();
        assert_eq!(s.content, [0, 1, 1, 3]);
        assert_eq!(budget, 0);
        assert!(debit(&mut budget, 1).is_err());
    }
}
