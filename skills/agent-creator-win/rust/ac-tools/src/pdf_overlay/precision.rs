//! lopdf 0.38 stores dictionary reals as f32. Preserve the source decimal for
//! coordinates which can cancel a large CTM translation. References still go
//! through the normal object table; we never reparse streams as PDF syntax.
use super::content::{name, Content};
use super::Result;
use lopdf::{Document, Object, ObjectId};
use std::collections::BTreeMap;

type Key = &'static [u8];
const FIELDS: [Key; 5] = [b"MediaBox", b"CropBox", b"UserUnit", b"BBox", b"Matrix"];

#[derive(Default)]
pub(super) struct Decimals(BTreeMap<(ObjectId, Key, usize), f64>);

fn contains_real(obj: &Object) -> bool {
    match obj {
        Object::Real(_) => true,
        Object::Array(a) if matches!(a.len(), 4 | 6) => {
            a.iter().any(|v| matches!(v, Object::Real(_)))
        }
        _ => false,
    }
}

impl Decimals {
    pub fn capture(
        &mut self,
        id: ObjectId,
        obj: &Object,
        source: &[u8],
        header: bool,
    ) -> Result<()> {
        let dict = match obj {
            Object::Stream(s) => Some(&s.dict),
            Object::Dictionary(d) => Some(d),
            _ if contains_real(obj) => None,
            _ => return Ok(()),
        };
        if dict.is_some_and(|d| !FIELDS.iter().any(|k| d.get(k).is_ok_and(contains_real))) {
            return Ok(());
        }
        let mut tokens = Content::new(source);
        if header {
            for _ in 0..3 {
                tokens.token(0)?.ok_or("Invalid PDF object header")?;
            }
        }
        let raw = tokens.token(0)?.ok_or("Missing PDF object")?;
        if let Some(d) = dict {
            let body = raw
                .strip_prefix(b"<<")
                .and_then(|x| x.strip_suffix(b">>"))
                .ok_or("Invalid geometry dictionary")?;
            let mut entries = Content::new(body);
            // Match lopdf's last-write-wins dictionary semantics so duplicate
            // geometry keys do not validate an overridden earlier value.
            let mut last_fields: BTreeMap<Key, &[u8]> = BTreeMap::new();
            while let Some(token) = entries.token(0)? {
                if !token.starts_with(b"/") {
                    continue;
                } // Remaining tokens of n g R.
                let key = name(token)?;
                let v = entries.token(0)?.ok_or("Missing PDF dictionary value")?;
                if let Some(&k) = FIELDS.iter().find(|&&k| k == key.as_slice()) {
                    last_fields.insert(k, v);
                }
            }
            for (k, v) in last_fields {
                let field = d.get(k).map_err(|e| e.to_string())?;
                if contains_real(field) {
                    self.capture_values(id, k, field, v)?;
                }
            }
        } else {
            self.capture_values(id, b"", obj, raw)?;
        }
        Ok(())
    }

    fn capture_values(
        &mut self,
        id: ObjectId,
        key: Key,
        object: &Object,
        raw: &[u8],
    ) -> Result<()> {
        let (items, body) = match object {
            Object::Array(a) => (
                a.as_slice(),
                raw.strip_prefix(b"[")
                    .and_then(|x| x.strip_suffix(b"]"))
                    .ok_or("Invalid PDF number array")?,
            ),
            _ => (std::slice::from_ref(object), raw),
        };
        let mut tokens = Content::new(body);
        for (i, item) in items.iter().enumerate() {
            let value = tokens.token(0)?.ok_or("Missing PDF numeric value")?;
            if matches!(item, Object::Reference(_)) {
                tokens.token(0)?;
                tokens.token(0)?;
            } else if let Object::Real(f) = item {
                let s = std::str::from_utf8(value).map_err(|_| "Invalid PDF decimal")?;
                // Match lopdf's direct decimal->f32 parse instead of double-rounding
                // via f64->f32, which disagrees near f32 midpoints.
                if s.parse::<f32>().ok() != Some(*f) {
                    return Err("Invalid PDF decimal".into());
                }
                let x = s
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("Invalid PDF decimal")?;
                if x != f64::from(*f) {
                    self.0.insert((id, key, i), x);
                }
            }
        }
        Ok(())
    }

    pub fn number(
        &self,
        doc: &Document,
        owner: ObjectId,
        key: Key,
        index: usize,
        raw: &Object,
    ) -> Result<f64> {
        let (source, obj) = doc.dereference(raw).map_err(|e| e.to_string())?;
        let n = match obj {
            Object::Integer(n) => *n as f64,
            Object::Real(n) => {
                let slot = match source {
                    Some(id) => (id, b"".as_slice(), 0),
                    None => (owner, key, index),
                };
                self.0.get(&slot).copied().unwrap_or(f64::from(*n))
            }
            _ => return Err("Expected numeric PDF value".into()),
        };
        if !n.is_finite() || n.abs() > 1e12 {
            return Err("Invalid PDF coordinate".into());
        }
        Ok(n)
    }

    pub fn numbers<const N: usize>(
        &self,
        doc: &Document,
        owner: ObjectId,
        key: Key,
        raw: &Object,
    ) -> Result<[f64; N]> {
        let (source, obj) = doc.dereference(raw).map_err(|e| e.to_string())?;
        let (id, field) = source
            .map(|id| (id, b"".as_slice()))
            .unwrap_or((owner, key));
        let a = obj.as_array().map_err(|e| e.to_string())?;
        if a.len() != N {
            return Err(format!("Expected {N} PDF numbers"));
        }
        let mut out = [0.; N];
        for (i, v) in a.iter().enumerate() {
            out[i] = self.number(doc, id, field, i, v)?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn compressed_page_keeps_its_decimal_despite_nested_decoys() {
        let mut doc = Document::new();
        let x = doc.add_object(Object::Real(10000200.0));
        let page = Object::Dictionary(dictionary! {
            "MediaBox" => vec![Object::Real(10000000.0), 0.into(), Object::Reference(x), 200.into()],
        });
        let id = doc.add_object(page);
        let mut decimals = Decimals::default();
        decimals
            .capture(x, doc.get_object(x).unwrap(), b"10000200.4", false)
            .unwrap();
        decimals.capture(id, doc.get_object(id).unwrap(),
            b"<< /More << /MediaBox [10 0 210 200] >> /Title ( /MediaBox [0 0 1 1] ) /Media#42ox [10000000.4 0 1 0 R 200] >>", false).unwrap();
        let raw = doc.get_dictionary(id).unwrap().get(b"MediaBox").unwrap();
        assert_eq!(
            decimals.numbers(&doc, id, b"MediaBox", raw).unwrap(),
            [10000000.4, 0., 10000200.4, 200.]
        );
    }
}
