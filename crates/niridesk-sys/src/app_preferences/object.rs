//! Lossless edits to one JSON object member. Serde consumes every key and value.
//! We track byte ranges and separators only. This avoids reserializing unrelated
//! records, changing custom formatting, or rounding opaque numbers through f64.
//! Duplicate decoded keys (including escaped aliases) make a write ambiguous.

use super::PreferenceError as Error;
use serde::{Deserialize, de::IgnoredAny};
use std::{collections::HashSet, ops::Range};

struct Field {
    key: String,
    start: usize,
    value: Range<usize>,
}

pub(super) struct Object<'a> {
    raw: &'a str,
    start: usize,
    fields: Vec<Field>,
}

fn skip_space(bytes: &[u8], i: &mut usize) {
    while matches!(bytes.get(*i), Some(b' ' | b'\r' | b'\n' | b'\t')) {
        *i += 1;
    }
}

fn consume<'a, T: Deserialize<'a>>(text: &'a str, pos: &mut usize) -> Result<T, Error> {
    let tail = text.get(*pos..).ok_or(Error::Malformed)?;
    let mut iter = serde_json::Deserializer::from_str(tail).into_iter::<T>();
    let value = iter.next().ok_or(Error::Malformed)??;
    *pos += iter.byte_offset();
    Ok(value)
}

impl<'a> Object<'a> {
    pub fn parse(raw: &'a str, max_fields: usize) -> Result<Self, Error> {
        let bytes = raw.as_bytes();
        let mut pos = 0;
        skip_space(bytes, &mut pos);
        if bytes.get(pos) != Some(&b'{') {
            return Err(Error::Malformed);
        }
        pos += 1;
        let start = pos;
        let mut fields = Vec::new();
        let mut keys = HashSet::new();
        loop {
            skip_space(bytes, &mut pos);
            if bytes.get(pos) == Some(&b'}') {
                break;
            }
            if !fields.is_empty() {
                if bytes.get(pos) != Some(&b',') {
                    return Err(Error::Malformed);
                }
                pos += 1;
                skip_space(bytes, &mut pos);
            }
            if fields.len() >= max_fields {
                return Err(Error::TooLarge);
            }
            let field_start = pos;
            let key: String = consume(raw, &mut pos)?;
            if !keys.insert(key.clone()) {
                return Err(Error::Malformed);
            }
            skip_space(bytes, &mut pos);
            if bytes.get(pos) != Some(&b':') {
                return Err(Error::Malformed);
            }
            pos += 1;
            skip_space(bytes, &mut pos);
            let value_start = pos;
            let _: IgnoredAny = consume(raw, &mut pos)?;
            fields.push(Field {
                key,
                start: field_start,
                value: value_start..pos,
            });
        }
        pos += 1;
        skip_space(bytes, &mut pos);
        if pos != bytes.len() {
            return Err(Error::Malformed);
        }
        Ok(Self { raw, start, fields })
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &'a str)> {
        self.fields
            .iter()
            .map(|f| (f.key.as_str(), &self.raw[f.value.clone()]))
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.iter().find_map(|(k, v)| (k == name).then_some(v))
    }

    pub fn empty(&self) -> bool {
        self.fields.is_empty()
    }

    fn deletion(&self, idx: usize) -> Range<usize> {
        let field = &self.fields[idx];
        // Prefer the preceding separator. Appending then deleting restores all original bytes.
        if idx > 0 {
            self.fields[idx - 1].value.end..field.value.end
        } else if let Some(next) = self.fields.get(1) {
            field.start..next.start
        } else {
            field.start..field.value.end
        }
    }

    /// Save only the key spelling and adjacent separators, never any sibling's data.
    pub fn removed_layout(&self, name: &str) -> Option<(usize, &'a str, &'a str)> {
        let idx = self.fields.iter().position(|field| field.key == name)?;
        let deleted = self.deletion(idx);
        let value = &self.fields[idx].value;
        Some((
            deleted.start,
            &self.raw[deleted.start..value.start],
            &self.raw[value.end..deleted.end],
        ))
    }

    pub fn set(&self, name: &str, value: Option<&str>) -> Result<String, Error> {
        if let Some(value) = value {
            serde_json::from_str::<IgnoredAny>(value)?;
        }
        let mut text = self.raw.to_owned();
        if let Some(idx) = self.fields.iter().position(|field| field.key == name) {
            let field = &self.fields[idx];
            if let Some(value) = value {
                text.replace_range(field.value.clone(), value);
            } else {
                text.replace_range(self.deletion(idx), "");
            }
        } else if let Some(value) = value {
            let (at, sep) = match self.fields.last() {
                Some(prev) => (prev.value.end, ","),
                None => (self.start, ""),
            };
            let quoted = serde_json::to_string(name)?;
            text.insert_str(at, &format!("{sep}{quoted}:{value}"));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_edit_preserves_duplicate_looking_strings_unicode_and_large_numbers() {
        let raw = "{ \r\n \"编辑器\":{\"x\":[1,{\"z\":\"},:\"}]}, \"a\\u0031\": 2.000, \"id\": 12345678901234567890123456  }\r\n";
        let values = Object::parse(raw, 3).unwrap();
        assert_eq!(values.get("a1"), Some("2.000"));
        assert_eq!(
            values.set("a1", Some("true")).unwrap(),
            raw.replace("2.000", "true")
        );
        for key in ["编辑器", "a1", "id"] {
            let removed = values.set(key, None).unwrap();
            let rest = Object::parse(&removed, 2).unwrap();
            assert_eq!(rest.get(key), None);
            for (other, val) in values.iter().filter(|(k, _)| *k != key) {
                assert_eq!(rest.get(other), Some(val));
            }
        }
        let inserted = values
            .set("new \"profile\"", Some("[false, null]"))
            .unwrap();
        let edited = Object::parse(&inserted, 4).unwrap();
        assert_eq!(edited.set("new \"profile\"", None).unwrap(), raw);
    }

    #[test]
    fn reject_trailing_commas_duplicate_keys_and_non_json_space() {
        for bad in [
            "",
            "[]",
            "null",
            "{",
            "{,}",
            "{\"a\":0,}",
            "{\"a\":true}{}",
            "{\"a\":1 \"b\":2}",
            "{\"a\":1,\"\\u0061\":2}",
            "{\"k\":[1,]}",
            "{\"k\":01}",
            r#"{"opaque":{"test":"\q"}}"#,
            r#"{"opaque":"\uFFX0"}"#,
            r#"{"opaque": 1e+}"#,
            "{\"k\":\"line\nbreak\"}",
            "{\u{00a0}}",
        ] {
            assert!(Object::parse(bad, 4).is_err(), "{bad}");
        }
        assert!(matches!(
            Object::parse("{\"a\":0}", 0),
            Err(Error::TooLarge)
        ));
        for raw in ["{}", "{ \r\n }"] {
            let inserted = Object::parse(raw, 1).unwrap().set("k", Some("23")).unwrap();
            assert_eq!(
                Object::parse(&inserted, 1).unwrap().set("k", None).unwrap(),
                raw
            );
        }
    }
}
