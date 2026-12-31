//! Safe parser for ExtendScript (`toSource()`) payloads and upstream `photoshop_execute_script` outputs.

use serde_json::{Map, Number, Value};

const MAX_LITERAL_DEPTH: usize = 64;
const MAX_LITERAL_LENGTH: usize = 4 * 1024 * 1024;
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

pub fn is_safe_int(n: i64) -> bool {
    (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&n)
}

pub fn json_safe_int(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return is_safe_int(i).then_some(i);
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite()
            && f.fract() == 0.0
            && f >= -(MAX_SAFE_INTEGER as f64)
            && f <= (MAX_SAFE_INTEGER as f64)
        {
            return Some(f as i64);
        }
    }
    None
}

/// Extract text blocks from an MCP tool result.
pub fn extract_tool_text(tool_res: &Value) -> String {
    tool_res
        .get("content")
        .and_then(|v| v.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Unwrap the payload returned by upstream `photoshop_execute_script`.
/// Handles:
/// - Real `@alisaitteke/photoshop-mcp` format: `"Custom script executed\nResult: \"({id:77,...})\""`
/// - Direct JSON after `Result: `: `"Custom script executed\nResult: {\"id\":77}"`
/// - Raw JSON or ExtendScript `toSource()` in `content[0].text`
/// - `structuredContent` fallback
pub fn extract_script_result(tool_res: &Value) -> Result<Value, String> {
    let raw_text = extract_tool_text(tool_res);
    if tool_res.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return Err(if raw_text.is_empty() {
            "Upstream photoshop_execute_script failed".to_string()
        } else {
            raw_text
        });
    }

    let trimmed = raw_text.trim();
    if let Some(rest) = strip_execute_script_prefix(trimmed) {
        if let Ok(parsed) = serde_json::from_str::<Value>(rest) {
            return match parsed {
                Value::String(inner) => Ok(parse_extendscript_payload(&inner)),
                other => Ok(other),
            };
        }
        return Ok(parse_extendscript_payload(rest));
    }

    if !trimmed.is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            return match parsed {
                Value::String(inner) => Ok(parse_extendscript_payload(&inner)),
                other => Ok(other),
            };
        }
        let lit = parse_extendscript_payload(trimmed);
        if !matches!(lit, Value::String(_)) {
            return Ok(lit);
        }
    }

    if let Some(sc) = tool_res.get("structuredContent") {
        if !sc.is_null() {
            return Ok(sc.clone());
        }
    }

    Ok(parse_extendscript_payload(trimmed))
}

fn strip_execute_script_prefix(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix("Custom script executed\nResult:") {
        return Some(rest.trim());
    }
    if let Some(rest) = text.strip_prefix("Custom script executed\r\nResult:") {
        return Some(rest.trim());
    }
    if let Some(idx) = text.find("\nResult:") {
        return Some(text[idx + "\nResult:".len()..].trim());
    }
    if let Some(rest) = text.strip_prefix("Result:") {
        return Some(rest.trim());
    }
    None
}

/// Parse an ExtendScript payload string (JSON or `toSource()` object/array literal).
pub fn parse_extendscript_payload(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Value::String(String::new());
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return v;
    }
    if let Some(v) = parse_to_source_literal(trimmed) {
        return v;
    }
    Value::String(trimmed.to_string())
}

/// Convert `ACTIVE_ID` script result into an integer document ID (`0` = no active document).
pub fn parse_active_id(val: &Value) -> Option<i64> {
    match val {
        Value::Number(_) => json_safe_int(val),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                Some(0)
            } else {
                t.parse::<i64>().ok().filter(|n| is_safe_int(*n))
            }
        }
        Value::Null => Some(0),
        _ => None,
    }
}

fn looks_like_extendscript_literal(s: &str) -> bool {
    (s.starts_with('(') && s.ends_with(')'))
        || (s.starts_with('{') && s.ends_with('}'))
        || (s.starts_with('[') && s.ends_with(']'))
}

fn parse_to_source_literal(source: &str) -> Option<Value> {
    if source.len() > MAX_LITERAL_LENGTH || !looks_like_extendscript_literal(source) {
        return None;
    }
    let mut reader = LiteralReader::new(source);
    let val = reader.read_root()?;
    Some(val)
}

struct LiteralReader<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> LiteralReader<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn read_root(&mut self) -> Option<Value> {
        let value = self.read_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return None;
        }
        Some(value)
    }

    fn read_value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_LITERAL_DEPTH {
            return None;
        }
        self.skip_ws();
        let ch = self.peek()?;
        match ch {
            b'{' => self.read_object(depth),
            b'(' => self.read_group(depth),
            b'[' => self.read_array(depth),
            b'"' | b'\'' => self.read_string().map(Value::String),
            b'-' | b'0'..=b'9' => self.read_number(),
            _ => self.read_keyword(),
        }
    }

    fn read_group(&mut self, depth: usize) -> Option<Value> {
        self.pos += 1;
        let value = self.read_value(depth + 1)?;
        self.skip_ws();
        if self.peek() != Some(b')') {
            return None;
        }
        self.pos += 1;
        Some(value)
    }

    fn read_object(&mut self, depth: usize) -> Option<Value> {
        let mut map = Map::new();
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(Value::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.read_key()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let value = self.read_value(depth + 1)?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return None;
                    }
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Some(Value::Object(map));
                }
                _ => return None,
            }
        }
    }

    fn read_array(&mut self, depth: usize) -> Option<Value> {
        let mut arr = Vec::new();
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(Value::Array(arr));
        }
        loop {
            let value = self.read_value(depth + 1)?;
            arr.push(value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return None;
                    }
                }
                Some(b']') => {
                    self.pos += 1;
                    return Some(Value::Array(arr));
                }
                _ => return None,
            }
        }
    }

    fn read_key(&mut self) -> Option<String> {
        match self.peek()? {
            b'"' | b'\'' => self.read_string(),
            _ => {
                if let Some(ident) = self.read_identifier() {
                    Some(ident)
                } else {
                    self.read_number_token()
                }
            }
        }
    }

    fn read_string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\'' => out.push('\''),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'0' if !self.peek().is_some_and(|b| b.is_ascii_digit()) => out.push('\0'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'v' => out.push('\u{000B}'),
                    b'x' => {
                        let hex = self.src.get(self.pos..self.pos + 2)?;
                        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return None;
                        }
                        let code = u8::from_str_radix(hex, 16).ok()?;
                        out.push(code as char);
                        self.pos += 2;
                    }
                    b'u' => {
                        let code = self.read_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate: consume paired \uXXXX low surrogate if present.
                            if self.src.get(self.pos..self.pos + 2) == Some("\\u") {
                                self.pos += 2;
                                let low = self.read_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    out.push(char::from_u32(cp)?);
                                    continue;
                                }
                                return None;
                            }
                            return None;
                        }
                        out.push(char::from_u32(code as u32)?);
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                let ch = self.src[self.pos..].chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }

    fn read_hex4(&mut self) -> Option<u16> {
        let hex = self.src.get(self.pos..self.pos + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let val = u16::from_str_radix(hex, 16).ok()?;
        self.pos += 4;
        Some(val)
    }

    fn read_number(&mut self) -> Option<Value> {
        let token = self.read_number_token()?;
        if !token.contains('.') && !token.contains('e') && !token.contains('E') {
            if let Ok(i) = token.parse::<i64>() {
                return Some(Value::Number(Number::from(i)));
            }
        }
        let f = token.parse::<f64>().ok()?;
        Number::from_f64(f).map(Value::Number)
    }

    fn read_number_token(&mut self) -> Option<String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut digits = 0usize;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
            digits += 1;
        }
        if digits == 0 {
            self.pos = start;
            return None;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos = exp_start;
            } else {
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
        }
        Some(self.src[start..self.pos].to_string())
    }

    fn read_keyword(&mut self) -> Option<Value> {
        let ident = self.read_identifier()?;
        match ident.as_str() {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            "null" | "undefined" => Some(Value::Null),
            _ => None,
        }
    }

    fn read_identifier(&mut self) -> Option<String> {
        let first = self.peek()?;
        if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
            return None;
        }
        let start = self.pos;
        self.pos += 1;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
                self.pos += 1;
            } else {
                break;
            }
        }
        Some(self.src[start..self.pos].to_string())
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C | 0x0B) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_tosource_object_with_parens_and_unquoted_keys() {
        let raw = r#"({id:77, width:1900, height:3000, revision:12, overview:true, detail:false, ow:973, oh:1536, rect:[10, 20, 300, 400], note:'ok'})"#;
        let v = parse_extendscript_payload(raw);
        assert_eq!(v["id"], json!(77));
        assert_eq!(v["width"], json!(1900));
        assert_eq!(v["overview"], json!(true));
        assert_eq!(v["rect"], json!([10, 20, 300, 400]));
        assert_eq!(v["note"], json!("ok"));
    }

    #[test]
    fn unwraps_upstream_execute_script_format() {
        let tool_res = json!({
            "content": [{
                "type": "text",
                "text": "Custom script executed\nResult: \"({id:42,width:1000,height:800,overview:true})\""
            }]
        });
        let v = extract_script_result(&tool_res).unwrap();
        assert_eq!(v["id"], json!(42));
        assert_eq!(v["width"], json!(1000));
    }

    #[test]
    fn parses_active_id_from_quoted_and_numeric_results() {
        let res_str = json!({
            "content": [{ "type": "text", "text": "Custom script executed\nResult: \"77\"" }]
        });
        let v1 = extract_script_result(&res_str).unwrap();
        assert_eq!(parse_active_id(&v1), Some(77));

        let res_num = json!({
            "content": [{ "type": "text", "text": "Custom script executed\nResult: 0" }]
        });
        let v2 = extract_script_result(&res_num).unwrap();
        assert_eq!(parse_active_id(&v2), Some(0));
    }

    #[test]
    fn parses_null_and_vertical_tab_without_accepting_octal() {
        let value = parse_to_source_literal(r#"({x:'a\0b\v', y:"\v\0"})"#).unwrap();
        assert_eq!(value["x"], "a\0b\u{b}");
        assert_eq!(value["y"], "\u{b}\0");
        assert!(parse_to_source_literal(r#"({x:'\012'})"#).is_none());
    }

    #[test]
    fn hex_escape_requires_two_hex_digits() {
        assert_eq!(
            parse_to_source_literal(r#"({x:"\x41"})"#).unwrap()["x"],
            "A"
        );
        assert!(parse_to_source_literal(r#"({x:"\x+1"})"#).is_none());
    }

    #[test]
    fn rejects_non_literal_code_injection() {
        let raw = "({id: (function(){return 1})()})";
        let v = parse_extendscript_payload(raw);
        assert!(v.is_string());
    }
}
