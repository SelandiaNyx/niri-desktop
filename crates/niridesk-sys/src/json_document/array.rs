//! Byte ranges for JSON arrays of opaque records. Only the chosen record (or its
//! adjacent separator on deletion) is replaced. Whitespace and unknown values in
//! neighbours survive without a round trip through serde_json::Value.

use super::{Error, consume, skip_space};
use serde::de::IgnoredAny;
use std::ops::Range;

pub(crate) struct Array<'a> {
    raw: &'a str,
    start: usize,
    spans: Vec<Range<usize>>,
}

impl<'a> Array<'a> {
    pub fn parse(raw: &'a str, limit: usize) -> Result<Self, Error> {
        let bytes = raw.as_bytes();
        let mut pos = 0;
        skip_space(bytes, &mut pos);
        if bytes.get(pos) != Some(&b'[') {
            return Err(Error::Malformed);
        }
        pos += 1;
        let start = pos;
        let mut spans = Vec::new();
        loop {
            skip_space(bytes, &mut pos);
            if bytes.get(pos) == Some(&b']') {
                break;
            }
            if !spans.is_empty() {
                if bytes.get(pos) != Some(&b',') {
                    return Err(Error::Malformed);
                }
                pos += 1;
                skip_space(bytes, &mut pos);
            }
            if spans.len() >= limit {
                return Err(Error::TooLarge);
            }
            let beg = pos;
            let _: IgnoredAny = consume(raw, &mut pos)?;
            spans.push(beg..pos);
        }
        pos += 1;
        skip_space(bytes, &mut pos);
        if pos != bytes.len() {
            return Err(Error::Malformed);
        }
        Ok(Self { raw, start, spans })
    }

    pub fn get(&self, index: usize) -> Option<&'a str> {
        self.spans.get(index).map(|span| &self.raw[span.clone()])
    }

    pub fn set(&self, index: usize, value: Option<&str>) -> Result<String, Error> {
        let mut text = self.raw.to_owned();
        if let Some(value) = value {
            serde_json::from_str::<IgnoredAny>(value)?;
            if index == self.spans.len() {
                if let Some(last) = self.spans.last() {
                    text.insert_str(last.end, &format!(",{value}"));
                } else {
                    text.insert_str(self.start, value);
                }
            } else {
                let range = self.spans.get(index).ok_or(Error::Malformed)?;
                text.replace_range(range.clone(), value);
            }
        } else {
            let span = self.spans.get(index).ok_or(Error::Malformed)?;
            let range = if index > 0 {
                self.spans[index - 1].end..span.end
            } else if let Some(next) = self.spans.get(1) {
                span.start..next.start
            } else {
                span.clone()
            };
            text.replace_range(range, "");
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separators_belong_to_one_element_only() {
        let raw = " [ { \"nested\": [1.2300, 3] }, \"} ,猫\", null ]\r\n";
        let array = Array::parse(raw, 3).unwrap();
        assert_eq!(array.get(1), Some("\"} ,猫\""));
        assert_eq!(
            array.set(1, Some("3")).unwrap(),
            raw.replace("\"} ,猫\"", "3")
        );
        for n in 0..3 {
            let next = array.set(n, None).unwrap();
            assert!(Array::parse(&next, 2).is_ok());
        }
        let longer = array.set(3, Some("false")).unwrap();
        assert_eq!(Array::parse(&longer, 4).unwrap().set(3, None).unwrap(), raw);
        for bad in ["[1,]", "[0 2]", "[,1]", "[]{}", "[1,2]"] {
            assert!(Array::parse(bad, 1).is_err());
        }
    }
}
