//! Compact, searchable string selectors shared by domain cards. Bound
//! the closed label's natural width, retain the full name in the popup,
//! and leave device discovery, localization and selection to the caller.
use super::set_pointer;
use gtk4::prelude::*;

/// `DropDown` whose closed button ellipsizes long hardware/profile names at `max_chars` (so it never
/// widens its row or the Studio window), while the popup list still shows every full label.
pub(in crate::domains) fn build_compact_dropdown(
    labels: &[String],
    max_chars: i32,
) -> gtk4::DropDown {
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let dd = gtk4::DropDown::from_strings(&refs);
    dd.set_valign(gtk4::Align::Center);

    let make_factory = |ellipsize: bool| {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                let lbl = gtk4::Label::new(None);
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("nd-user-content");
                lbl.set_xalign(0.0);
                if ellipsize {
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_width_chars(1);
                    lbl.set_max_width_chars(max_chars.max(4));
                }
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                && let Some(str_obj) = item.item().and_downcast::<gtk4::StringObject>()
                && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
            {
                lbl.set_text(&str_obj.string());
            }
        });
        factory
    };
    dd.set_factory(Some(&make_factory(true)));
    dd.set_list_factory(Some(&make_factory(false)));
    set_pointer(&dd);
    dd
}
