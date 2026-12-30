//! Replay a finite, ordered set of approved fields over the original
//! bytes. The resulting projection must be exact. Undo uses identical
//! replay in the forward direction, even for a raw-editor receipt.

use super::{
    Group, Issue, Key, Value, Values, read,
    spans::{
        self,
        Token::{self, Arg, Flag},
    },
};

fn option(src: &str, path: &[&str], name: &str, token: Option<Token<'_>>) -> Result<String, Issue> {
    let mut next = path.to_vec();
    next.push(name);
    spans::patch(src, &next, token)
}

fn keyboard(src: &str, previous: &Value, layout: &str, variant: &str) -> Result<String, Issue> {
    let path = Key::Keyboard.path();
    // Keep raw strings, explicit empty variants and comments intact when
    // changing only one half of the pair.
    let mut next = src.to_owned();
    if !matches!(previous, Value::Keyboard { layout: old, .. } if old == layout) {
        next = option(src, path, "layout", Some(Arg(&format!("\"{layout}\""))))?;
    }
    if matches!(previous, Value::Keyboard { variant: old, .. } if old == variant) {
        return Ok(next);
    }
    let variant_raw = format!("\"{variant}\"");
    option(
        &next,
        path,
        "variant",
        (!variant.is_empty()).then_some(Arg(&variant_raw)),
    )
}

fn corners(src: &str, mask: u8) -> Result<String, Issue> {
    let path = Key::Corners.path();
    let mut next = option(src, path, "off", (mask == 0).then_some(Flag("")))?;
    for (i, key) in read::CORNERS.iter().enumerate().rev() {
        next = option(&next, path, key, (mask & (1 << i) != 0).then_some(Flag("")))?;
    }
    Ok(next)
}

fn shadow(src: &str, value: &Value) -> Result<String, Issue> {
    let path = Key::Shadow.path();
    let next = option(
        src,
        path,
        "off",
        (*value == Value::On(false)).then_some(Flag("")),
    )?;
    option(
        &next,
        path,
        "on",
        (*value == Value::On(true)).then_some(Flag("")),
    )
}

fn replace(src: &str, key: Key, previous: &Value, value: &Value) -> Result<String, Issue> {
    if !key.accepts(value) {
        return Err(Issue::Invalid);
    }
    let path = key.path();
    let literal;
    let token = match (key, value) {
        (Key::Keyboard, Value::Keyboard { layout, variant }) => {
            return keyboard(src, previous, layout, variant);
        }
        (Key::Corners, Value::Corners(mask)) => return corners(src, *mask),
        (Key::Shadow, _) => return shadow(src, value),
        (Key::Motion, Value::On(motion)) => (!*motion).then_some(Flag("")),
        (Key::Focus, Value::On(focus)) => focus.then_some(Flag(" max-scroll-amount=\"0%\"")),
        (Key::Warp, Value::Choice(v)) => Some(Flag(match v.as_str() {
            "" => "",
            "center-xy" => " mode=\"center-xy\"",
            "center-xy-always" => " mode=\"center-xy-always\"",
            _ => return Err(Issue::Invalid),
        })),
        (_, Value::On(active)) => active.then_some(Flag("")),
        (_, Value::Number(n)) => {
            literal = n.to_string();
            Some(Arg(&literal))
        }
        (_, Value::Choice(text)) => {
            // Validated enumerations and #rrggbb[aa] only; no free-form KDL.
            literal = format!("\"{text}\"");
            Some(Arg(&literal))
        }
        (_, Value::Unset) => None,
        _ => return Err(Issue::Invalid),
    };
    spans::patch(src, path, token)
}

pub(super) fn compose(
    src: &str,
    group: Group,
    before: &Values,
    request: &Values,
) -> Result<(String, Values), Issue> {
    let mut out = src.to_owned();
    let mut changes = Values::new();
    let mut expected = before.clone();
    for (&key, value) in request {
        if !group.keys().contains(&key) {
            return Err(Issue::Invalid);
        }
        let original = before.get(&key).ok_or(Issue::Protected)?;
        if original == value {
            continue;
        }
        out = replace(&out, key, original, value)?;
        expected.insert(key, value.clone());
        changes.insert(key, value.clone());
    }
    if changes.is_empty() {
        return Err(Issue::NoChange);
    }
    if out == src || read::values(&out, group)? != expected {
        return Err(Issue::Protected);
    }
    Ok((out, changes))
}

/// Mark only a new desktop file, never adopt a hand-written document
/// just because someone changed one value through the form.
pub(super) fn mark_creation(text: &mut String, group: Group) {
    use super::super::{desktop_kdl::HEADER, reviewed::Leaf};
    if group.leaf() == Leaf::Desktop {
        text.insert_str(0, &format!("{HEADER}\n"));
    }
}

/// Refuse another group's receipt, changed trivia and unknown fields.
/// This comparison includes the entire original text, not just decoded
/// values. A special "undo" side channel cannot be hidden in a comment.
pub(super) fn inverse(
    old: Option<&str>,
    now: &str,
    group: Group,
    values: &Values,
) -> Result<Values, Issue> {
    let created = old.is_none();
    let old = old.unwrap_or_default();
    let before = read::values(old, group)?;
    let delta: Values = values
        .iter()
        .filter(|(k, v)| before.get(k) != Some(*v))
        .map(|(k, v)| (*k, v.clone()))
        .collect();
    let (mut replay, _) = compose(old, group, &before, &delta).map_err(|_| Issue::NoUndo)?;
    // A prior version created unmarked leaves. Accept exactly that
    // spelling or the current marker, never arbitrary introductory text.
    if created && replay != now {
        mark_creation(&mut replay, group);
    }
    if replay != now {
        return Err(Issue::NoUndo);
    }
    delta
        .into_keys()
        .map(|key| Ok((key, before.get(&key).ok_or(Issue::NoUndo)?.clone())))
        .collect()
}
