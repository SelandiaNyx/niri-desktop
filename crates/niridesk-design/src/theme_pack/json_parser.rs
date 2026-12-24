//! Compact pure-Rust strict RFC 8259 JSON parser (zero external dependencies) used by
//! `.ndtheme` decoding to keep `niridesk-design` deps limited to `serde + thiserror`.

use std::collections::BTreeMap;

use super::schema::ThemePackError;

/// Maximum permitted nesting depth for JSON parsing.
const MAX_JSON_DEPTH: usize = 8;

pub(super) enum JsonValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array,
    Object(BTreeMap<String, JsonValue>),
}

pub(super) struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    pub(super) fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
        }
    }

    pub(super) fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    pub(super) fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ThemePackError> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(ThemePackError::InvalidJson(format!(
                "expected '{}' at byte {}",
                expected as char, self.pos
            ))),
        }
    }

    pub(super) fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ThemePackError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ThemePackError::InvalidJson(
                "nesting depth exceeded".to_string(),
            ));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => {
                self.parse_array_skip(depth + 1)?;
                Ok(JsonValue::Array)
            }
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.parse_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Num),
            _ => Err(ThemePackError::InvalidJson(format!(
                "unexpected token at byte {}",
                self.pos
            ))),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, ThemePackError> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(ThemePackError::InvalidJson(format!(
                "invalid literal at byte {}",
                self.pos
            )))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ThemePackError> {
        self.expect_byte(b'{')?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            let val = self.parse_value(depth)?;
            if map.insert(key.clone(), val).is_some() {
                return Err(ThemePackError::InvalidJson(format!(
                    "duplicate key '{key}'"
                )));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => {
                    return Err(ThemePackError::InvalidJson(format!(
                        "expected ',' or '}}' at byte {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_array_skip(&mut self, depth: usize) -> Result<(), ThemePackError> {
        self.expect_byte(b'[')?;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let _ = self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => {
                    return Err(ThemePackError::InvalidJson(format!(
                        "expected ',' or ']' at byte {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, ThemePackError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| {
                        ThemePackError::InvalidJson("unterminated escape".to_string())
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let end = self.pos + 4;
                            if end > self.src.len() {
                                return Err(ThemePackError::InvalidJson(
                                    "short \\u escape".to_string(),
                                ));
                            }
                            let hex = std::str::from_utf8(&self.src[self.pos..end])
                                .map_err(|_| ThemePackError::InvalidJson("bad \\u".to_string()))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| ThemePackError::InvalidJson("bad \\u hex".to_string()))?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                ThemePackError::InvalidJson("invalid unicode scalar".to_string())
                            })?;
                            out.push(ch);
                            self.pos = end;
                        }
                        _ => {
                            return Err(ThemePackError::InvalidJson(format!(
                                "invalid escape '\\{}'",
                                esc as char
                            )));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(ThemePackError::InvalidJson(
                        "unescaped control character in string".to_string(),
                    ));
                }
                _ => {
                    // Decode UTF-8 sequence starting at `self.pos`.
                    let rest = std::str::from_utf8(&self.src[self.pos..]).map_err(|_| {
                        ThemePackError::InvalidJson("invalid UTF-8 in string".to_string())
                    })?;
                    let ch = rest.chars().next().ok_or_else(|| {
                        ThemePackError::InvalidJson("unterminated string".to_string())
                    })?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(ThemePackError::InvalidJson(
            "unterminated string".to_string(),
        ))
    }

    fn parse_number(&mut self) -> Result<f64, ThemePackError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let int_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == int_start {
            return Err(ThemePackError::InvalidJson("invalid number".to_string()));
        }
        if self.pos - int_start > 1 && self.src[int_start] == b'0' {
            return Err(ThemePackError::InvalidJson(
                "leading zero in number".to_string(),
            ));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(ThemePackError::InvalidJson(
                    "missing fraction digits".to_string(),
                ));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(ThemePackError::InvalidJson(
                    "missing exponent digits".to_string(),
                ));
            }
        }
        let slice = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| ThemePackError::InvalidJson("invalid number encoding".to_string()))?;
        let val: f64 = slice
            .parse()
            .map_err(|_| ThemePackError::InvalidJson(format!("bad number '{slice}'")))?;
        if !val.is_finite() {
            return Err(ThemePackError::InvalidJson(
                "non-finite number rejected".to_string(),
            ));
        }
        Ok(val)
    }
}
