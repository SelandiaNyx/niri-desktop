//! Patch the exact argument span, never pretty-print the compositor file.
//! The captured include graph is revalidated by the publication transaction.
//! A stored override is not evidence of the live session's final precedence.

use super::{DesktopField as Field, Issue};
use ::kdl::{KdlDocument, KdlNode};

fn names(field: Field) -> Result<(&'static str, &'static str), Issue> {
    Ok(match field {
        Field::Cursor => ("cursor", "xcursor-theme"),
        Field::Size => ("cursor", "xcursor-size"),
        Field::Animations => ("animations", "off"),
        _ => return Err(Issue::Custom),
    })
}

fn unique<'a>(doc: &'a KdlDocument, name: &str) -> Result<Option<&'a KdlNode>, Issue> {
    let mut items = doc.nodes().iter().filter(|n| n.name().value() == name);
    let node = items.next();
    if items.next().is_some() || node.is_some_and(|n| n.ty().is_some()) {
        return Err(Issue::Custom);
    }
    Ok(node)
}

fn children<'a>(doc: &'a KdlDocument, group: &str) -> Result<Option<&'a KdlDocument>, Issue> {
    let Some(node) = unique(doc, group)? else {
        return Ok(None);
    };
    if !node.entries().is_empty() {
        return Err(Issue::Custom);
    }
    node.children().map(Some).ok_or(Issue::Custom)
}

pub(super) fn read(field: Field, text: &str) -> Result<Option<String>, Issue> {
    let doc = crate::niri::includes::parse(text).map_err(|_| Issue::Custom)?;
    let (group, key) = names(field)?;
    let node = children(&doc, group)?
        .map(|d| unique(d, key))
        .transpose()?
        .flatten();
    let Some(node) = node else {
        // For animations this means "no off flag in this leaf". Another
        // included file may still turn motion off.
        return Ok((field == Field::Animations).then(|| "1".to_owned()));
    };
    if node.children().is_some() {
        return Err(Issue::Custom);
    }
    let value = match (field, node.entries()) {
        (Field::Animations, []) => "0".to_owned(),
        (Field::Size, [item]) if item.ty().is_none() && item.name().is_none() => {
            item.value().as_i64().ok_or(Issue::Custom)?.to_string()
        }
        (Field::Cursor, [item]) if item.ty().is_none() && item.name().is_none() => {
            let v = item.value().as_string().ok_or(Issue::Custom)?;
            if v.len() > 512 || v.chars().any(char::is_control) {
                return Err(Issue::Custom);
            }
            super::patch::safe(v)?;
            v.to_owned()
        }
        _ => return Err(Issue::Custom),
    };
    Ok(Some(value))
}

fn remove_off(src: &str, node: &KdlNode) -> Result<String, Issue> {
    let mut range = node.span().offset()..node.span().offset() + node.span().len();
    // A bare flag may have a trailing semicolon or end-of-line comment.
    // Keep comments even on a line that no longer contains an active key.
    if src.get(range.clone()) != Some("off") {
        return Err(Issue::Custom);
    }
    let tail = &src[range.end..];
    let trimmed = tail.trim_start_matches([' ', '\t']);
    if trimmed.starts_with(';') {
        range.end += tail.len() - trimmed.len() + 1;
    }
    let line_start = src[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = src[range.end..]
        .find('\n')
        .map_or(src.len(), |i| range.end + i + 1);
    if src[line_start..range.start].trim().is_empty() && src[range.end..line_end].trim().is_empty()
    {
        range = line_start..line_end;
    }
    let mut next = src.to_owned();
    next.replace_range(range, "");
    Ok(next)
}

pub(super) fn edit(field: Field, src: &str, value: &str) -> Result<String, Issue> {
    let original = read(field, src)?;
    if original.as_deref() == Some(value) {
        return Ok(src.to_owned());
    }
    let doc = crate::niri::includes::parse(src).map_err(|_| Issue::Custom)?;
    let (group, key) = names(field)?;
    let body = children(&doc, group)?;
    let mut next = src.to_owned();
    let argument = match field {
        Field::Cursor => format!(" \"{value}\""),
        Field::Size => format!(" {value}"),
        _ => String::new(),
    };
    if let Some(node) = body.map(|d| unique(d, key)).transpose()?.flatten() {
        if field == Field::Animations {
            return remove_off(src, node);
        }
        let item = node.get(0).ok_or(Issue::Custom)?;
        let range = item.span().offset()..item.span().offset() + item.span().len();
        if src.get(range.clone()) != Some(item.value_repr().ok_or(Issue::Custom)?) {
            return Err(Issue::Custom);
        }
        next.replace_range(range, argument.trim_start());
        return Ok(next);
    }
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some(body) = body {
        let start = body.span().offset();
        if !src.get(..start).is_some_and(|s| s.ends_with('{')) {
            return Err(Issue::Custom);
        }
        let insert = if src[start..].starts_with(nl) {
            format!("{nl}    {key}{argument}")
        } else {
            format!(" {key}{argument};")
        };
        next.insert_str(start, &insert);
    } else {
        if !src.is_empty() && !src.ends_with('\n') {
            next.push_str(nl);
        }
        next.push_str(&format!("{group} {{{nl}    {key}{argument}{nl}}}{nl}"));
    }
    Ok(next)
}
