//! Pure scroll-bounds math, GTK4 `GtkViewport` unwrapping, ancestor disclosure expansion,
//! and visibility checks for `DomainCoordinator` and `domains::subtabs`.
//!
//! Does NOT own coordinator state or timers; all helpers operate strictly on coordinates
//! or borrowed widget handles.

use gtk4::prelude::*;

/// Unwrap GTK4's implicit `GtkViewport` wrapper so `compute_bounds` returns layout coordinates
/// relative to the scrollable content root (invariant to current scroll adjustment values).
pub(in crate::domains) fn resolve_scroll_content_root(
    scroller: &gtk4::ScrolledWindow,
) -> Option<gtk4::Widget> {
    let child = scroller.child()?;
    if let Ok(vp) = child.clone().downcast::<gtk4::Viewport>() {
        vp.child().or(Some(child))
    } else {
        Some(child)
    }
}

pub(in crate::domains) fn compute_settled_scroll_y(card_y: f64, upper: f64, page_size: f64) -> f64 {
    if !card_y.is_finite() || !upper.is_finite() || !page_size.is_finite() || page_size <= 0.0 {
        return 0.0;
    }
    let max_y = (upper - page_size).max(0.0);
    if !max_y.is_finite() {
        return 0.0;
    }
    (card_y - 16.0).clamp(0.0, max_y)
}

pub(in crate::domains) fn compute_centered_pill_x(
    pill_left: f64,
    pill_w: f64,
    upper: f64,
    page_size: f64,
) -> f64 {
    if !pill_left.is_finite()
        || !pill_w.is_finite()
        || !upper.is_finite()
        || !page_size.is_finite()
        || pill_w < 0.0
        || page_size <= 0.0
        || upper <= page_size
    {
        return 0.0;
    }
    let max_x = (upper - page_size).max(0.0);
    if !max_x.is_finite() {
        return 0.0;
    }
    if pill_w >= page_size {
        pill_left.clamp(0.0, max_x)
    } else {
        (pill_left + pill_w * 0.5 - page_size * 0.5).clamp(0.0, max_x)
    }
}

/// Walk up from `widget` to `stop_at`, expanding every ancestor `gtk4::Revealer`
/// (from `build_disclosure`) and legacy `gtk4::Expander` so deep-jumped cards inside
/// folded progressive-disclosure sections become visible before scrolling.
pub(super) fn expand_ancestor_expanders(widget: &gtk4::Widget, stop_at: &gtk4::Widget) {
    let mut cur = widget.parent();
    while let Some(w) = cur {
        if let Some(rev) = w.downcast_ref::<gtk4::Revealer>()
            && !rev.reveals_child()
        {
            rev.set_reveal_child(true);
        } else if let Some(exp) = w.downcast_ref::<gtk4::Expander>()
            && !exp.is_expanded()
        {
            exp.set_expanded(true);
        }
        if w == *stop_at {
            break;
        }
        cur = w.parent();
    }
}

/// Check widget `:visible` flags along the parent chain up to `scroller` (`gtk_widget_get_visible`)
/// rather than `gtk_widget_is_visible`, which returns `false` whenever the top-level window is
/// unmapped (such as during `--self-test` or cold-start before `present()`).
pub(in crate::domains) fn is_card_visible_within_scroller(
    card: &gtk4::Widget,
    scroller: &gtk4::ScrolledWindow,
) -> bool {
    let scroller_w = scroller.upcast_ref::<gtk4::Widget>();
    let mut cur = Some(card.clone());
    while let Some(w) = cur {
        if !w.get_visible() {
            return false;
        }
        if w == *scroller_w {
            return true;
        }
        cur = w.parent();
    }
    card.get_visible()
}

pub(super) fn scroll_card_into_view_once(
    scroller: &gtk4::ScrolledWindow,
    card: &gtk4::Widget,
) -> bool {
    if !is_card_visible_within_scroller(card, scroller) {
        return false;
    }
    let Some(content_root) = resolve_scroll_content_root(scroller) else {
        return false;
    };
    let Some(bounds) = card.compute_bounds(&content_root) else {
        return false;
    };
    let vadj = scroller.vadjustment();
    let upper = vadj.upper();
    let page_size = vadj.page_size();
    let bound_y = f64::from(bounds.y());
    let bound_h = f64::from(bounds.height());
    if !upper.is_finite()
        || !page_size.is_finite()
        || !bound_y.is_finite()
        || !bound_h.is_finite()
    {
        return false;
    }
    if bound_h <= 0.0 && bound_y == 0.0 && upper <= page_size {
        return false;
    }
    let target_y = compute_settled_scroll_y(bound_y, upper, page_size);
    vadj.set_value(target_y);
    true
}

pub(in crate::domains) fn scroll_pill_horizontally_into_view(
    scroller: &gtk4::ScrolledWindow,
    pill: &gtk4::Widget,
    bar_root: &gtk4::Widget,
) {
    let hadj = scroller.hadjustment();
    let page_size = hadj.page_size();
    let upper = hadj.upper();
    if !page_size.is_finite() || !upper.is_finite() || page_size <= 0.0 || upper <= page_size {
        return;
    }
    let Some(bounds) = pill.compute_bounds(bar_root) else {
        return;
    };
    let pill_x = f64::from(bounds.x());
    let pill_w = f64::from(bounds.width());
    if !pill_x.is_finite() || !pill_w.is_finite() || pill_w <= 0.0 {
        return;
    }
    let target_x = compute_centered_pill_x(pill_x, pill_w, upper, page_size);
    hadj.set_value(target_x);
}
