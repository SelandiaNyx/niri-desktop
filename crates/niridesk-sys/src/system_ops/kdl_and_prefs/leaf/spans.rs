//! Plain, single-occurrence KDL paths. Edits splice original byte spans,
//! never serialize a document. Ambiguous groups, unexpected properties,
//! comments inside removed tokens and unsupported shapes stay read-only.
//! A bounded parse precedes every splice, then Niri validates the graph.

use super::Issue;
use kdl::{KdlDocument, KdlEntry, KdlNode};
use std::ops::Range;

pub(crate) fn parse(text: &str) -> Result<KdlDocument, Issue> {
    crate::niri::includes::parse(text).map_err(|_| Issue::Protected)
}

fn unique<'a>(doc: &'a KdlDocument, name: &str) -> Result<Option<&'a KdlNode>, Issue> {
    let mut nodes = doc.nodes().iter().filter(|n| n.name().value() == name);
    let first = nodes.next();
    if nodes.next().is_some() || first.is_some_and(|n| n.ty().is_some()) {
        return Err(Issue::Protected);
    }
    Ok(first)
}

pub(super) fn group<'a>(
    doc: &'a KdlDocument,
    path: &[&str],
) -> Result<Option<&'a KdlDocument>, Issue> {
    let mut doc = doc;
    for name in path {
        let Some(node) = unique(doc, name)? else {
            return Ok(None);
        };
        if !node.entries().is_empty() {
            return Err(Issue::Protected);
        }
        doc = node.children().ok_or(Issue::Protected)?;
    }
    Ok(Some(doc))
}

pub(crate) fn get<'a>(doc: &'a KdlDocument, path: &[&str]) -> Result<Option<&'a KdlNode>, Issue> {
    let (key, parents) = path.split_last().ok_or(Issue::Protected)?;
    let Some(branch) = group(doc, parents)? else {
        return Ok(None);
    };
    let found = unique(branch, key)?;
    if found.is_some_and(|v| v.children().is_some()) {
        return Err(Issue::Protected);
    }
    Ok(found)
}

pub(super) fn arg<'a>(node: &'a KdlNode, name: Option<&str>) -> Result<&'a KdlEntry, Issue> {
    let [item] = node.entries() else {
        return Err(Issue::Protected);
    };
    if item.ty().is_some() || item.name().map(|id| id.value()) != name {
        return Err(Issue::Protected);
    }
    Ok(item)
}

pub(super) fn flag(doc: &KdlDocument, path: &[&str]) -> Result<bool, Issue> {
    match get(doc, path)? {
        None => Ok(false),
        Some(n) if n.entries().is_empty() => Ok(true),
        Some(_) => Err(Issue::Protected),
    }
}

// Only trusted callers choose a path and compose a literal. A Flag
// may contain a fixed property like mode="center-xy".
#[derive(Clone, Copy)]
pub(crate) enum Token<'a> {
    Arg(&'a str),
    Flag(&'a str),
}

fn erase(src: &str, mut span: Range<usize>) -> Range<usize> {
    // Consume one optional semicolon, leaving inline comments and subsequent
    // instructions intact. Drop the line only if it otherwise has no content.
    let tail = &src[span.end..];
    let trimmed = tail.trim_start_matches([' ', '\t']);
    if trimmed.starts_with(';') {
        span.end += tail.len() - trimmed.len() + 1;
    }
    let first = src[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let last = src[span.end..]
        .find('\n')
        .map_or(src.len(), |i| span.end + i + 1);
    if src[first..span.start].trim().is_empty() && src[span.end..last].trim().is_empty() {
        span = first..last;
    }
    span
}

fn insert(src: &str, tree: &KdlDocument, path: &[&str], line: String) -> Result<String, Issue> {
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let (_, ancestors) = path.split_last().ok_or(Issue::Protected)?;
    let mut line = line;
    for depth in (1..=ancestors.len()).rev() {
        let indent = "    ".repeat(depth);
        if let Some(doc) = group(tree, &ancestors[..depth])? {
            let start = doc.span().offset();
            if !src.get(..start).is_some_and(|s| s.ends_with('{')) {
                return Err(Issue::Protected);
            }
            let mut next = src.to_owned();
            let added = if src[start..].starts_with(nl) {
                format!("{nl}{indent}{line}")
            } else {
                format!(" {line};")
            };
            next.insert_str(start, &added);
            return Ok(next);
        }
        let parent = "    ".repeat(depth - 1);
        let key = ancestors[depth - 1];
        line = format!("{key} {{{nl}{indent}{line}{nl}{parent}}}");
    }
    let mut next = src.to_owned();
    if !src.is_empty() && !src.ends_with('\n') {
        next.push_str(nl);
    }
    next.push_str(&line);
    next.push_str(nl);
    Ok(next)
}

pub(crate) fn patch(src: &str, path: &[&str], token: Option<Token<'_>>) -> Result<String, Issue> {
    let tree = parse(src)?;
    let name = *path.last().ok_or(Issue::Protected)?;
    let render = |item| match item {
        Token::Arg(raw) => format!("{name} {raw}"),
        Token::Flag(tail) => format!("{name}{tail}"),
    };
    let Some(node) = get(&tree, path)? else {
        return match token {
            None => Ok(src.to_owned()),
            Some(item) => insert(src, &tree, path, render(item)),
        };
    };
    let (range, replacement) = existing(src, node, name, token)?;
    let mut next = src.to_owned();
    next.replace_range(range, &replacement);
    Ok(next)
}

/// Return the exact token or deletion range, before editing. A reset
/// receipt can retain just the displaced bytes, with no need to infer
/// their boundaries by comparing two strings with repeated context.
pub(super) fn existing(
    src: &str,
    node: &KdlNode,
    name: &str,
    token: Option<Token<'_>>,
) -> Result<(Range<usize>, String), Issue> {
    if let Some(Token::Arg(literal)) = token {
        let item = arg(node, None)?;
        let start = item.span().offset();
        let span = start..start + item.span().len();
        if src.get(span.clone()) != Some(item.value_repr().ok_or(Issue::Protected)?) {
            return Err(Issue::Protected);
        }
        return Ok((span, literal.to_owned()));
    }
    let start = node.span().offset();
    let span = start..start + node.span().len();
    let raw = src.get(span.clone()).ok_or(Issue::Protected)?;
    if raw.contains(['/', '\\', '\r', '\n']) || !raw.starts_with(name) {
        return Err(Issue::Protected);
    }
    if let Some(Token::Flag(tail)) = token {
        Ok((span, format!("{name}{tail}")))
    } else {
        Ok((erase(src, span), String::new()))
    }
}
