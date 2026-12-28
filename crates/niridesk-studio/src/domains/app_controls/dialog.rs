//! Common application editor host for Adw 1.5. Keep the list and the editor
//! in one native surface. A large GtkPopover can be clipped at the display
//! edge and can receive different Wayland presentation times from its parent.
//! The toolbar stays reachable while only the form scrolls on small displays.

use super::Controls;
use gtk4::prelude::*;
use libadwaita::prelude::AdwDialogExt;
use std::rc::Rc;

impl Controls {
    pub(crate) fn present(
        &self,
        anchor: &gtk4::Button,
        title: &str,
        build: impl FnOnce(&Rc<Self>, &libadwaita::Dialog) -> gtk4::Box,
    ) {
        if !self.feedback.current() || !anchor.is_mapped() {
            return;
        }
        let dialog = libadwaita::Dialog::builder()
            .title(title)
            .content_width(460)
            .build();
        dialog.add_css_class("nd-app-editor");
        // Reserve a separate toolbar slot. An overlaid toast can intercept
        // a second click on Undo (and hide the result it describes).
        let status = gtk4::Label::builder()
            .accessible_role(gtk4::AccessibleRole::Status)
            .wrap(true)
            .max_width_chars(44)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(8)
            .visible(false)
            .build();
        status.add_css_class("nd-caption");
        status.add_css_class("nd-user-content");
        let local = Rc::new(Self {
            feedback: self.feedback.in_dialog(&status),
            caption: Default::default(),
            dialog: dialog.downgrade(),
            ..self.clone()
        });
        let form = build(&local, &dialog);
        form.set_margin_start(10);
        form.set_margin_end(10);
        form.set_margin_bottom(10);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(540)
            .child(&form)
            .build();
        let toolbar = libadwaita::ToolbarView::new();
        toolbar.add_css_class("nd-app-sheet");
        toolbar.add_top_bar(&libadwaita::HeaderBar::new());
        toolbar.set_content(Some(&scroller));
        toolbar.add_bottom_bar(&status);
        dialog.set_child(Some(&toolbar));
        dialog.present(Some(anchor));
        crate::i18n_helpers::localize_gtk_stock_chrome(
            dialog.upcast_ref::<gtk4::Widget>(),
            self.loc,
        );
    }
}
