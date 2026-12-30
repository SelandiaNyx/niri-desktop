//! Read only the controlled tokens from one leaf, never infer them by
//! searching comment text. Unknown shapes protect the matching field;
//! custom unrelated bindings, colors and device settings remain opaque.

use super::{
    Group, Issue, Key, Value, Values,
    spans::{arg, flag, get, group, parse},
};
use kdl::{KdlDocument, KdlNode};

pub(super) const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

/// Skip unreadable fields. Absence is explicit (Unset) and must not be
/// confused with an unsupported declaration that the editor cannot modify.
pub(super) fn values(text: &str, group: Group) -> Result<Values, Issue> {
    let tree = parse(text)?;
    Ok(group
        .keys()
        .iter()
        .filter_map(|&key| value(&tree, key).ok().map(|v| (key, v)))
        .collect())
}

fn text<'a>(node: &'a KdlNode, name: Option<&str>) -> Result<&'a str, Issue> {
    arg(node, name)?.value().as_string().ok_or(Issue::Protected)
}

fn keyboard(doc: &KdlDocument) -> Result<Value, Issue> {
    let scope = ["input", "keyboard"];
    if let Some(keys) = group(doc, &scope)?
        && keys.nodes().iter().any(|n| n.name().value() == "xkb-file")
    {
        return Err(Issue::Protected);
    }
    let path = Key::Keyboard.path();
    let Some(xkb) = group(doc, path)? else {
        return Ok(Value::Unset);
    };
    if xkb.nodes().iter().any(|n| n.name().value() == "file") {
        return Err(Issue::Protected);
    }
    let read = |name| -> Result<Option<String>, Issue> {
        get(xkb, &[name])?
            .map(|node| {
                let v = text(node, None)?;
                if v.len() > 128
                    || !v
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-+,".contains(&b))
                {
                    return Err(Issue::Protected);
                }
                Ok(v.to_owned())
            })
            .transpose()
    };
    match (read("layout")?, read("variant")?) {
        (None, None) => Ok(Value::Unset),
        (Some(layout), variant) if !layout.is_empty() => Ok(Value::Keyboard {
            layout,
            variant: variant.unwrap_or_default(),
        }),
        _ => Err(Issue::Protected),
    }
}

fn corners(doc: &KdlDocument) -> Result<Value, Issue> {
    let Some(group) = group(doc, Key::Corners.path())? else {
        return Ok(Value::Unset);
    };
    if group.nodes().iter().any(|n| {
        let key = n.name().value();
        key != "off" && !CORNERS.contains(&key)
    }) {
        return Err(Issue::Protected);
    }
    let mut mask = 0;
    for (i, key) in CORNERS.iter().enumerate() {
        if flag(group, &[key])? {
            mask |= 1 << i;
        }
    }
    match (flag(group, &["off"])?, mask) {
        (true, 0) => Ok(Value::Corners(0)),
        (true, _) => Err(Issue::Protected),
        (false, 0) => Ok(Value::Unset),
        (false, v) => Ok(Value::Corners(v)),
    }
}

fn shadow(doc: &KdlDocument) -> Result<Value, Issue> {
    let Some(branch) = group(doc, Key::Shadow.path())? else {
        return Ok(Value::Unset);
    };
    match (flag(branch, &["on"])?, flag(branch, &["off"])?) {
        (true, false) => Ok(Value::On(true)),
        (false, true) => Ok(Value::On(false)),
        (false, false) => Ok(Value::Unset),
        (true, true) => Err(Issue::Protected),
    }
}

pub(super) fn value(doc: &KdlDocument, key: Key) -> Result<Value, Issue> {
    use Key::*;
    match key {
        Keyboard => return keyboard(doc),
        Shadow => return shadow(doc),
        Corners => return corners(doc),
        // Absent flags mean precisely "not declared by this leaf". They
        // are never advertised as the compositor's final effective state.
        Motion => return Ok(Value::On(!flag(doc, key.path())?)),
        NumLock | MouseNatural | Tap | DisableWhileTyping | TouchNatural => {
            return Ok(Value::On(flag(doc, key.path())?));
        }
        Focus => {
            let Some(node) = get(doc, key.path())? else {
                return Ok(Value::On(false));
            };
            return if node.entries().is_empty() || text(node, Some("max-scroll-amount"))? == "0%" {
                Ok(Value::On(true))
            } else {
                Err(Issue::Protected)
            };
        }
        Column => {
            if let Some(parent) = group(doc, &["layout", "default-column-width"])?
                && parent
                    .nodes()
                    .iter()
                    .any(|n| n.name().value() != "proportion")
            {
                return Err(Issue::Protected);
            }
        }
        _ => {}
    }
    let Some(node) = get(doc, key.path())? else {
        return Ok(Value::Unset);
    };
    let value = match key {
        Warp if node.entries().is_empty() => Value::Choice(String::new()),
        Warp => Value::Choice(text(node, Some("mode"))?.to_owned()),
        MouseCurve | TapMap | Backdrop => Value::Choice(text(node, None)?.to_owned()),
        _ => {
            let raw = arg(node, None)?.value();
            let n = raw
                .as_f64()
                .or_else(|| raw.as_i64().map(|n| n as f64))
                .ok_or(Issue::Protected)?;
            // Do not clamp an out-of-range manual value to a preset.
            if !n.is_finite() || n.abs() > 1_000_000. {
                return Err(Issue::Protected);
            }
            return Ok(Value::Number(n));
        }
    };
    key.accepts(&value).then_some(value).ok_or(Issue::Protected)
}
