//! Build the review toolbar in the existing Spatial Glass card. Register
//! map/unmap and draft revisions here so no background job starts during
//! construction. GTK widgets own sessions, which hold only weak widgets.

use super::*;
use crate::domains::make_pill_button;

pub(in crate::domains::notifications_keybinds::window_rules_ui) fn wire_rules_load_and_save(
    ui: &RulesComposerUi,
    body: &gtk4::Box,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let refresh = make_pill_button(tr(loc, "刷新规则", "Refresh rules"), false);
    let open = make_pill_button(tr(loc, "查看原文", "View source"), false);
    let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo.set_visible(false);
    toolbar.append(&refresh);
    toolbar.append(&open);
    toolbar.append(&undo);
    let status = gtk4::Label::builder()
        .xalign(0.)
        .width_chars(1)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .build();
    status.add_css_class("nd-caption");
    body.prepend(&status);
    body.prepend(&toolbar);
    if runtime.read_only_mode {
        toolbar.set_sensitive(false);
        ui.builder_disc.set_sensitive(false);
        ui.count_badge.set_text(ui.ro_tip);
        status.set_text(tr(
            loc,
            "只读预览，未读取个人规则。",
            "Read-only preview. Personal rules were not opened.",
        ));
        return;
    }

    let owner = Rc::new(Editor {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        generation: coord.generation(),
        ticket: Cell::default(),
        draft: Cell::default(),
        busy: ui.save_busy.clone(),
        loading: ui.rules_loading.clone(),
        editing: ui.editing_rule_id.clone(),
        original: RefCell::default(),
        reset: ui.reset_form_fn.clone(),
        validate: ui.validate_live.clone(),
        form: WeakSaveFormHandles::from_composer_ui(ui),
        rows: Rows::new(ui),
        source: RefCell::default(),
        dialog: glib::WeakRef::new(),
        builder: ui.builder_disc.downgrade(),
        toolbar: toolbar.downgrade(),
        status: status.downgrade(),
        undo: undo.downgrade(),
    });
    let editor = owner.clone();
    refresh.connect_clicked(move |_| editor.load());
    let editor = owner.clone();
    open.connect_clicked(move |_| {
        if editor.active() && !editor.busy.get() {
            editor.coord.show_config("niri.custom_window_rules");
        }
    });
    let editor = owner.clone();
    undo.connect_clicked(move |button| {
        if button.is_mapped() && button.is_sensitive() {
            editor.mutate(Mutation::Undo);
        }
    });
    let editor = owner.clone();
    ui.btn_save_rule.connect_clicked(move |button| {
        if button.is_mapped() && button.is_sensitive() {
            editor.submit();
        }
    });
    for entry in [
        &ui.name_entry,
        &ui.app_id_entry,
        &ui.title_entry,
        &ui.workspace_entry,
    ] {
        let save = ui.btn_save_rule.downgrade();
        entry.connect_activate(move |_| {
            if let Some(btn) = save.upgrade().filter(|b| b.is_mapped() && b.is_sensitive()) {
                btn.emit_clicked();
            }
        });
        let editor = owner.clone();
        entry.connect_changed(move |_| editor.bump_draft());
    }
    for switch in [
        &ui.floating_sw,
        &ui.maximized_sw,
        &ui.fullscreen_sw,
        &ui.privacy_sw,
        &ui.opacity_sw,
        &ui.width_sw,
    ] {
        let editor = owner.clone();
        switch.connect_active_notify(move |_| editor.bump_draft());
    }
    for scale in [&ui.opacity_scale, &ui.width_scale] {
        let editor = owner.clone();
        scale.connect_value_changed(move |_| editor.bump_draft());
    }
    let editor = owner.clone();
    status.connect_map(move |_| editor.load());
    status.connect_unmap(move |_| {
        owner.ticket.set(owner.ticket.get().wrapping_add(1));
        if let Some(dialog) = owner.dialog.upgrade() {
            dialog.force_close();
        }
    });
}

impl Editor {
    fn bump_draft(&self) {
        self.draft.set(self.draft.get().wrapping_add(1));
    }
}
