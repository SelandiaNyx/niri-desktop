//! Structural, bounded parser for public firewalld zone data. Ignore no
//! policy-bearing element. Unsupported rules stay with the original owner.
//! The manager would erase comments on rewrite, so even an otherwise valid
//! commented override is visible without being eligible for a saved edit.

use super::super::{Issue, Result, daemon::validate, request::valid_name};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use std::collections::BTreeMap;

pub(super) struct Parsed {
    pub keys: Vec<String>,
    pub context: String,
    pub editable: bool,
}

const NO: Issue = Issue::Protected;

fn attributes<'a>(e: &'a BytesStart<'_>) -> Result<BTreeMap<&'a str, String>> {
    let mut attrs = BTreeMap::new();
    for a in e.attributes() {
        let a = a.map_err(|_| NO)?;
        let k = std::str::from_utf8(a.key.into_inner()).map_err(|_| NO)?;
        let v = std::str::from_utf8(&a.value).map_err(|_| NO)?;
        if attrs.len() >= 2
            || v.is_empty()
            || v.len() > 128
            || v.contains(['&', '<', '>', '\'', '"'])
            || v.chars().any(char::is_control)
            || attrs.insert(k, v.to_owned()).is_some()
        {
            return Err(NO);
        }
    }
    Ok(attrs)
}

fn leaf(e: &BytesStart<'_>, keys: &mut Vec<String>, context: &mut Vec<String>) -> Result<()> {
    let attrs = attributes(e)?;
    let get = |key: &str| attrs.get(key).map(String::as_str).ok_or(NO);
    match e.name().as_ref() {
        b"service" if attrs.len() == 1 && valid_name(get("name")?) => {
            keys.push(format!("service:{}", get("name")?))
        }
        b"port" if attrs.len() == 2 => keys.push(format!("{}/{}", get("port")?, get("protocol")?)),
        b"forward" | b"masquerade" if attrs.is_empty() => {
            let entry = std::str::from_utf8(e.as_ref())
                .map_err(|_| NO)?
                .trim()
                .to_owned();
            if context.contains(&entry) {
                return Err(NO);
            }
            context.push(entry);
        }
        b"interface" if attrs.len() == 1 && valid_name(get("name")?) => {
            let entry = format!("iface:{}", get("name")?);
            if context.contains(&entry) {
                return Err(NO);
            }
            context.push(entry);
        }
        _ => return Err(NO),
    }
    Ok(())
}

pub(super) fn parse(text: &str) -> Result<Parsed> {
    let mut xml = Reader::from_str(text);
    xml.config_mut().check_comments = true;
    let mut root = false;
    let mut done = false;
    let mut declared = false;
    let mut labels = BTreeMap::new();
    let mut label = None;
    let mut context = Vec::new();
    let mut keys = Vec::new();
    let mut editable = true;
    for _ in 0..8192 {
        match xml.read_event().map_err(|_| NO)? {
            Event::Decl(head) if !declared && !root && !done => {
                if head.version().map_err(|_| NO)?.as_ref() != b"1.0"
                    || head
                        .encoding()
                        .is_some_and(|value| !value.is_ok_and(|v| v.eq_ignore_ascii_case(b"utf-8")))
                {
                    return Err(NO);
                }
                declared = true;
            }
            Event::Start(e) if !root && !done && e.name().as_ref() == b"zone" => {
                // Explicit ACCEPT/DROP/REJECT targets have different port
                // semantics. Never display them as ordinary allow policies.
                if !attributes(&e)?.is_empty() {
                    return Err(NO);
                }
                root = true;
            }
            Event::Start(e)
                if root
                    && label.is_none()
                    && matches!(e.name().as_ref(), b"short" | b"description") =>
            {
                let key = if e.name().as_ref() == b"short" {
                    "short"
                } else {
                    "description"
                };
                if !attributes(&e)?.is_empty() || labels.insert(key, String::new()).is_some() {
                    return Err(NO);
                }
                label = Some(key);
            }
            Event::End(e) if root => {
                if let Some(key) = label.take() {
                    if e.name().as_ref() != key.as_bytes() {
                        return Err(NO);
                    }
                } else if e.name().as_ref() == b"zone" {
                    root = false;
                    done = true;
                } else {
                    return Err(NO);
                }
            }
            Event::Empty(e) if root && label.is_none() => leaf(&e, &mut keys, &mut context)?,
            Event::Text(raw) => {
                let data = std::str::from_utf8(raw.as_ref()).map_err(|_| NO)?;
                if let Some(key) = label {
                    if data.len() > 16 * 1024
                        || data
                            .chars()
                            .any(|c| c.is_control() && !c.is_ascii_whitespace())
                    {
                        return Err(NO);
                    }
                    labels.get_mut(key).ok_or(NO)?.push_str(data);
                } else if !data.trim().is_empty() {
                    return Err(NO);
                }
            }
            Event::Comment(_) => editable = false,
            Event::Eof if done => {
                context.sort_unstable();
                let context = serde_json::to_string(&(labels, context)).map_err(|_| NO)?;
                return Ok(Parsed {
                    keys: validate(keys)?,
                    context,
                    editable,
                });
            }
            // In particular, no custom entities, DTD, nested rules, CDATA
            // or processing instructions are expanded or resolved.
            _ => return Err(NO),
        }
    }
    Err(NO)
}
