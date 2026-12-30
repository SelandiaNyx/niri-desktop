//! Patch the exact argument span, never pretty-print the compositor file.
//! The captured include graph is revalidated by the publication transaction.
//! A stored override is not evidence of the live session's final precedence.

use super::{DesktopField as Field, Issue};
use crate::system_ops::kdl_and_prefs::leaf::spans::{self, Token};

fn names(field: Field) -> Result<(&'static str, &'static str), Issue> {
    Ok(match field {
        Field::Cursor => ("cursor", "xcursor-theme"),
        Field::Size => ("cursor", "xcursor-size"),
        Field::Animations => ("animations", "off"),
        _ => return Err(Issue::Custom),
    })
}

pub(super) fn read(field: Field, text: &str) -> Result<Option<String>, Issue> {
    let doc = spans::parse(text).map_err(|_| Issue::Custom)?;
    let (group, key) = names(field)?;
    let Some(node) = spans::get(&doc, &[group, key]).map_err(|_| Issue::Custom)? else {
        // For animations this means "no off flag in this leaf". Another
        // included file may still turn motion off.
        return Ok((field == Field::Animations).then(|| "1".to_owned()));
    };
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

pub(super) fn edit(field: Field, src: &str, value: &str) -> Result<String, Issue> {
    let original = read(field, src)?;
    if original.as_deref() == Some(value) {
        return Ok(src.to_owned());
    }
    let (group, key) = names(field)?;
    let quoted;
    let token = match field {
        Field::Animations => (value == "0").then_some(Token::Flag("")),
        Field::Cursor => {
            quoted = format!("\"{value}\"");
            Some(Token::Arg(&quoted))
        }
        Field::Size => Some(Token::Arg(value)),
        _ => return Err(Issue::Custom),
    };
    // The layout and accessibility shortcuts must agree byte for byte;
    // they share the raw editor's single revision and inverse check.
    spans::patch(src, &[group, key], token).map_err(|_| Issue::Custom)
}
