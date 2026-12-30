//! Review only presentation values whose raw spans are known-safe. A mixed
//! document may contain any existing commands, secrets or includes. Every
//! other byte must match, with each reviewed span in its original position.
//! Never feed a raw file, a parser diagnostic or a protected line to the UI.

use super::manager::KdlFileStatus;
use crate::niri::includes;
use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};

const PREVIEW: usize = 48 * 1024;
const MAX_LINES: usize = 600;

pub(super) fn compare(
    path: &str,
    current: Option<&str>,
    saved: Option<&str>,
) -> (KdlFileStatus, String) {
    use KdlFileStatus::*;
    if current == saved {
        return (Unchanged, String::new());
    }
    let basename = path.rsplit('/').next().unwrap_or("");
    if matches!(
        basename,
        "monitor.kdl" | "display-settings.kdl" | "render-guard.kdl"
    ) {
        return (Screen, String::new());
    }
    if path.starts_with("theme/") || basename == "theme.kdl" {
        return (Protected, String::new());
    }
    let (Some(left), Some(right)) = (
        projection(current.unwrap_or("")),
        projection(saved.unwrap_or("")),
    ) else {
        return (Unverified, String::new());
    };
    if left.fixed != right.fixed || left.visible == right.visible {
        return (Protected, String::new());
    }
    let diff = crate::generate_unified_diff(&left.visible, &right.visible, path);
    if diff.is_empty() || diff.len() > PREVIEW {
        return (Unverified, String::new());
    }
    let result = match (current, saved) {
        (None, Some(_)) => Create,
        (Some(_), None) => Remove,
        _ => Ready,
    };
    (result, diff)
}

struct Projection {
    fixed: String,
    visible: String,
}

/// The parser's byte spans exclude the node terminator. Require a complete
/// lexical match for the projected fragments. In particular a slash-dashed
/// child ignored by the KDL parser, a comment or an escape cannot be smuggled
/// through the display allowlist. All mixed-file separators remain frozen.
fn projection(source: &str) -> Option<Projection> {
    let doc = includes::parse(source).ok()?;
    let mut result = Projection {
        fixed: String::new(),
        visible: String::new(),
    };
    let mut last = 0;
    project(&doc, source, "", &mut last, &mut result)?;
    result.fixed.push_str(source.get(last..)?);
    // A wholly presentational leaf may gain or lose nodes, including
    // creation under an existing optional include. No hidden text may vanish.
    if result
        .fixed
        .bytes()
        .all(|c| c == 0 || c == b';' || c.is_ascii_whitespace())
    {
        result.fixed.clear();
    }
    if result.visible.len() > PREVIEW || result.visible.lines().count() > MAX_LINES {
        return None;
    }
    Some(result)
}

fn project(
    doc: &KdlDocument,
    source: &str,
    parent: &str,
    last: &mut usize,
    out: &mut Projection,
) -> Option<()> {
    for node in doc.nodes() {
        let name = node.name().value();
        if !recognized(parent, name) || node.ty().is_some() {
            continue;
        }
        let pos = node.span().offset();
        let end = pos.checked_add(node.span().len())?;
        let text = source.get(pos..end)?;
        if plain(text) && public_node(node, 0) {
            out.fixed.push_str(source.get(*last..pos)?);
            out.fixed.push('\0');
            *last = end;
            if !parent.is_empty() {
                out.visible.push_str(parent);
                out.visible.push_str(" / ");
            }
            out.visible.push_str(text);
            out.visible.push('\n');
        } else if node.entries().is_empty()
            && let Some(children) = node.children()
        {
            // Headers, comments and any unknown descendants stay opaque;
            // only the innermost safe child may differ.
            let path = if parent.is_empty() {
                name.to_owned()
            } else {
                format!("{parent} / {name}")
            };
            if path.len() > 256 {
                return None;
            }
            project(children, source, &path, last, out)?;
        }
    }
    Some(())
}

fn plain(text: &str) -> bool {
    text.len() <= PREVIEW
        && text.bytes().all(|c| {
            matches!(c, b'\t' | b'\r' | b'\n' | b' '..=b'~')
                && !matches!(c, b'/' | b'\\' | b'(' | b')')
        })
}

fn public_node(node: &KdlNode, depth: usize) -> bool {
    if depth > 10
        || node.ty().is_some()
        || !node
            .entries()
            .iter()
            .all(|e| public_value(node.name().value(), e))
    {
        return false;
    }
    node.children().is_none_or(|doc| {
        doc.nodes().iter().all(|child| {
            recognized(node.name().value(), child.name().value()) && public_node(child, depth + 1)
        })
    })
}

fn recognized(parent: &str, name: &str) -> bool {
    if parent.is_empty() {
        return matches!(
            name,
            "layout"
                | "animations"
                | "overview"
                | "cursor"
                | "hotkey-overlay"
                | "input"
                | "window-rule"
        );
    }
    // Unknown groups are never traversed. A window-rule is never released
    // wholesale if it has application matchers or capture/recording policy.
    match name {
        "keyboard" | "mouse" | "touchpad" | "trackpoint" => parent == "input",
        "repeat-rate" | "repeat-delay" | "accel-speed" | "scroll-factor" | "natural-scroll"
        | "tap" => matches!(
            parent.rsplit(" / ").next(),
            Some("keyboard" | "mouse" | "touchpad" | "trackpoint")
        ),
        _ => matches!(
            name,
            "gaps"
                | "center-focused-column"
                | "always-center-single-column"
                | "empty-workspace-above-first"
                | "preset-column-widths"
                | "default-column-width"
                | "preset-window-heights"
                | "proportion"
                | "fixed"
                | "column-display"
                | "default-column-display"
                | "tab-indicator"
                | "focus-ring"
                | "border"
                | "shadow"
                | "insert-hint"
                | "struts"
                | "left"
                | "right"
                | "top"
                | "bottom"
                | "width"
                | "on"
                | "off"
                | "offset"
                | "position"
                | "softness"
                | "spread"
                | "color"
                | "active-color"
                | "inactive-color"
                | "urgent-color"
                | "active-gradient"
                | "inactive-gradient"
                | "urgent-gradient"
                | "background-color"
                | "hide-when-typing"
                | "hide-after-inactive-ms"
                | "xcursor-size"
                | "zoom"
                | "backdrop-color"
                | "skip-at-startup"
                | "slowdown"
                | "workspace-switch"
                | "horizontal-view-movement"
                | "window-open"
                | "window-close"
                | "window-movement"
                | "window-resize"
                | "overview-open-close"
                | "config-notification-open-close"
                | "exit-confirmation-open-close"
                | "screenshot-ui-open"
                | "spring"
                | "duration-ms"
                | "curve"
                | "geometry-corner-radius"
                | "clip-to-geometry"
                | "draw-border-with-background"
                | "opacity"
        ),
    }
}

fn public_value(name: &str, entry: &KdlEntry) -> bool {
    if entry.ty().is_some()
        || entry.name().is_some_and(|p| {
            !matches!(
                p.value(),
                "x" | "y"
                    | "from"
                    | "to"
                    | "angle"
                    | "relative-to"
                    | "damping-ratio"
                    | "stiffness"
                    | "epsilon"
            )
        })
    {
        return false;
    }
    match entry.value() {
        KdlValue::Bool(_) => true,
        KdlValue::Base10(v) => number(name, *v as f64),
        KdlValue::Base10Float(v) => number(name, *v),
        KdlValue::String(v) => {
            matches!(
                v.as_str(),
                "never"
                    | "always"
                    | "on-overflow"
                    | "normal"
                    | "tabbed"
                    | "left"
                    | "right"
                    | "top"
                    | "bottom"
                    | "window"
                    | "workspace-view"
                    | "linear"
                    | "ease-out-quad"
                    | "ease-out-cubic"
                    | "ease-out-expo"
                    | "ease-out-quart"
                    | "ease-out-quint"
                    | "ease-in-out-cubic"
            ) || v.strip_prefix('#').is_some_and(|hex| {
                matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|c| c.is_ascii_hexdigit())
            })
        }
        _ => false,
    }
}

fn number(name: &str, value: f64) -> bool {
    let range = match name {
        "opacity" => 0.35..=1.0,
        "zoom" | "proportion" => 0.05..=1.0,
        "scroll-factor" | "slowdown" => 0.1..=10.0,
        "repeat-rate" => 1.0..=100.0,
        "repeat-delay" => 100.0..=2500.0,
        "accel-speed" => -1.0..=1.0,
        "xcursor-size" => 8.0..=128.0,
        "duration-ms" | "hide-after-inactive-ms" => 0.0..=60000.0,
        "gaps" | "width" | "geometry-corner-radius" | "softness" => 0.0..=128.0,
        "left" | "right" | "top" | "bottom" | "spread" | "offset" => -128.0..=128.0,
        _ => -16384.0..=16384.0,
    };
    value.is_finite() && range.contains(&value)
}
