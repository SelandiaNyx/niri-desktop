//! Decode one bounded IPP 2.0 reply. Validate the request ID, delimiters,
//! field tags and continuation structure before projecting any record.
//! Ignore unsolicited values without copying them, especially job titles,
//! document names, device URIs, status messages or authentication fields.

use super::{
    Issue, Result,
    wire::{self, Call},
};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Group {
    fields: BTreeMap<String, Field>,
    invalid: bool,
}

struct Field {
    tag: u8,
    values: Vec<Zeroizing<Vec<u8>>>,
}

impl Group {
    /// Keep malformed rows in collision detection. They never project
    /// into an actionable record but could share a name or numeric ID.
    pub(super) fn candidates(&self, key: &str) -> impl Iterator<Item = &[u8]> {
        self.fields
            .get(key)
            .into_iter()
            .flat_map(|field| field.values.iter().map(|v| v.as_slice()))
    }

    fn field(&self, key: &str, tag: u8) -> Option<&Field> {
        let field = self.fields.get(key)?;
        (!self.invalid && field.tag == tag).then_some(field)
    }

    fn value(&self, key: &str, tag: u8) -> Option<&[u8]> {
        let field = self.field(key, tag)?;
        let [value] = field.values.as_slice() else {
            return None;
        };
        Some(value.as_slice())
    }

    pub(super) fn text(&self, key: &str, tag: u8) -> Option<&str> {
        std::str::from_utf8(self.value(key, tag)?).ok()
    }
    pub(super) fn number(&self, key: &str, tag: u8) -> Option<u32> {
        let value = i32::from_be_bytes(self.value(key, tag)?.try_into().ok()?);
        u32::try_from(value).ok()
    }
    pub(super) fn boolean(&self, key: &str) -> Option<bool> {
        match self.value(key, wire::BOOLEAN)? {
            [0] => Some(false),
            [1] => Some(true),
            _ => None,
        }
    }
    pub(super) fn lowest_marker(&self) -> Option<u8> {
        self.field("marker-levels", wire::INTEGER)?
            .values
            .iter()
            .filter_map(|value| {
                let n = i32::from_be_bytes(value.as_slice().try_into().ok()?);
                u8::try_from(n).ok().filter(|v| *v <= 100)
            })
            .min()
    }
}

struct Frame<'a>(&'a [u8]);

impl<'a> Frame<'a> {
    fn bytes(&mut self, size: usize) -> Result<&'a [u8]> {
        let (data, left) = self.0.split_at_checked(size).ok_or(Issue::Invalid)?;
        self.0 = left;
        Ok(data)
    }
    fn number(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(
            self.bytes(2)?.try_into().map_err(|_| Issue::Invalid)?,
        ))
    }
    fn item(&mut self) -> Result<&'a [u8]> {
        let n = usize::from(self.number()?);
        self.bytes(n)
    }
}

/// Only an exact successful-ok with the reviewed attributes is success.
/// The CUPS scheduler reports client-error-not-found for empty lists too.
/// The caller distinguishes that case from a missing individual object.
pub(super) fn decode(data: &[u8], id: u32, call: Call<'_>) -> Result<Vec<Group>> {
    let mut frame = Frame(data);
    if frame.bytes(2)? != [2, 0] {
        return Err(Issue::Invalid);
    }
    let status = frame.number()?;
    if frame.bytes(4)? != id.to_be_bytes() || frame.bytes(1)? != [1] {
        return Err(Issue::Invalid);
    }
    // Do not act on a status until its frame is complete. In particular
    // an unframed NOT_FOUND must never mean "no existing default".

    // RFC 8010 requires these two operation attributes first, in order.
    if frame.bytes(1)? != [wire::CHARSET]
        || frame.item()? != b"attributes-charset"
        || !frame.item()?.eq_ignore_ascii_case(b"utf-8")
        || frame.bytes(1)? != [wire::LANGUAGE]
        || frame.item()? != b"attributes-natural-language"
    {
        return Err(Issue::Invalid);
    }
    let language = frame.item()?;
    if language.is_empty()
        || language.len() > 63
        || !language
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    {
        return Err(Issue::Invalid);
    }
    let mut groups = Vec::new();
    let mut previous: Option<(&str, u8)> = None;
    let mut fields = 0;
    loop {
        let tag = frame.bytes(1)?[0];
        if tag == 3 {
            if !frame.0.is_empty() {
                return Err(Issue::Invalid);
            }
            return match status {
                0 => Ok(groups),
                0x0401..=0x0403 => Err(Issue::Denied),
                0x0406 if groups.is_empty() => Err(Issue::NotFound),
                0x0404 => Err(Issue::Changed),
                0x0501 => Err(Issue::Unsupported),
                _ => Err(Issue::Invalid),
            };
        }
        if tag == call.group() {
            if groups.len() > wire::MAX_RECORDS {
                return Err(Issue::Incomplete);
            }
            groups.push(Group::default());
            previous = None;
            fields = 0;
            continue;
        }
        // Unsupported groups, collection members and extension tags are
        // not part of this protocol. Refuse ambiguous nested structures.
        if !(0x10..=0x5f).contains(&tag) || matches!(tag, 0x34 | 0x37 | 0x4a) || fields >= 256 {
            return Err(Issue::Invalid);
        }
        fields += 1;
        let raw = frame.item()?;
        let value = frame.item()?;
        let continuation = raw.is_empty();
        let key = if continuation {
            let (name, kind) = previous.ok_or(Issue::Invalid)?;
            if kind != tag {
                return Err(Issue::Invalid);
            }
            name
        } else {
            if raw.len() > 255
                || !raw
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            {
                return Err(Issue::Invalid);
            }
            std::str::from_utf8(raw).map_err(|_| Issue::Invalid)?
        };
        previous = Some((key, tag));
        let Some(group) = groups.last_mut() else {
            continue;
        };
        if !call.attributes().contains(&key) {
            continue;
        }
        if value.len() > 512 {
            group.invalid = true;
            continue;
        }
        if !continuation && group.fields.contains_key(key) {
            group.invalid = true;
        }
        let field = group.fields.entry(key.into()).or_insert_with(|| Field {
            tag,
            values: Vec::new(),
        });
        if field.values.len() >= 64 {
            return Err(Issue::Invalid);
        } else {
            field.values.push(Zeroizing::new(value.to_vec()));
        }
    }
}
