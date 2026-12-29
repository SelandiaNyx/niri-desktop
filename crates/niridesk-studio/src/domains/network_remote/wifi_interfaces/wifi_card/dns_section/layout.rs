//! Compact native controls for the existing net-wifi card. Device labels
//! are untrusted user content. Presets stay unselected for a custom policy
//! and cannot change the form before the backend confirms the new state.

use super::{Phase, View, copy};
use crate::domains::audio_capture::build_compact_dropdown;
use crate::domains::network_remote::wifi_interfaces::helpers::{
    dns_preset_button_label, dns_preset_tooltip,
};
use crate::domains::{
    WeakSegmentedControl, build_group_label, build_list, build_list_row, build_segmented,
    make_pill_button, set_pointer,
};
use gtk4::{glib::WeakRef, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::DnsPreset;
use niridesk_sys::dbus_services::nm_settings::dns::{
    DnsChange, DnsDevice, DnsIssue, DnsReview, DnsScope,
};
use std::rc::Weak;

pub(super) struct Controls {
    pub container: WeakRef<gtk4::Box>,
    pub interfaces: WeakRef<gtk4::Box>,
    pub presets: WeakSegmentedControl<DnsPreset>,
    pub scopes: WeakSegmentedControl<DnsScope>,
    targets: WeakRef<gtk4::DropDown>,
    current: WeakRef<gtk4::Label>,
    message: WeakRef<gtk4::Label>,
    undo: WeakRef<gtk4::Button>,
    refresh: WeakRef<gtk4::Button>,
}

pub(super) fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(64);
    label
}

impl Controls {
    pub(super) fn build(body: &gtk4::Box, loc: UiLocale, view: &Weak<View>) -> Self {
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title = build_group_label(tr(
            loc,
            "活跃网络接口与 DNS 控制",
            "Active interfaces and DNS",
        ));
        title.set_hexpand(true);
        title.set_xalign(0.0);
        header.append(&title);
        let refresh = gtk4::Button::from_icon_name("view-refresh-symbolic");
        refresh.add_css_class("nd-icon-btn");
        let tip = tr(
            loc,
            "刷新网络接口和 DNS 设置",
            "Refresh interfaces and DNS settings",
        );
        refresh.set_tooltip_text(Some(tip));
        refresh.update_property(&[gtk4::accessible::Property::Label(tip)]);
        set_pointer(&refresh);
        let weak = view.clone();
        refresh.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.refresh(None);
            }
        });
        header.append(&refresh);
        body.append(&header);
        let interfaces = build_list();
        body.append(&interfaces);
        let container = build_list();

        let target = build_list_row(
            Some("network-server-symbolic"),
            tr(loc, "目标连接", "Connection"),
            Some(tr(
                loc,
                "只列出单设备活跃连接",
                "Active single-device connections only",
            )),
            false,
        );
        let targets = build_compact_dropdown(&[copy::choose(loc).to_owned()], 32);
        targets.add_css_class("nd-user-content");
        targets.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[target
            .title
            .upcast_ref()])]);
        let weak = view.clone();
        targets.connect_selected_notify(move |dd| {
            if let Some(view) = weak.upgrade() {
                view.select(dd.selected().checked_sub(1).map(|i| i as usize), None);
            }
        });
        target.trailing.append(&targets);
        container.append(&target.root);

        let scope = build_list_row(None, tr(loc, "生效范围", "Scope"), None, false);
        let options = [
            (
                DnsScope::Live,
                tr(loc, "仅本次连接", "This connection"),
                Some(copy::scope(DnsScope::Live, loc)),
            ),
            (
                DnsScope::Saved,
                tr(loc, "保存到配置", "Saved profile"),
                Some(copy::scope(DnsScope::Saved, loc)),
            ),
        ];
        let weak = view.clone();
        let scopes = build_segmented(&options, DnsScope::Live, move |scope| {
            if let Some(view) = weak.upgrade().filter(|v| v.phase.get() == Phase::Ready) {
                view.scope.set(scope);
                view.render();
            }
        });
        scope.trailing.append(&scopes.container);
        container.append(&scope.root);
        let presets_row = build_list_row(None, tr(loc, "DNS 预设", "DNS presets"), None, false);
        let options = DnsPreset::ALL.map(|p| {
            (
                p,
                dns_preset_button_label(p, loc),
                Some(dns_preset_tooltip(p, loc)),
            )
        });
        let weak = view.clone();
        let presets = build_segmented(&options, DnsPreset::AutomaticDhcp, move |preset| {
            if let Some(view) = weak.upgrade() {
                view.review(Some(preset));
            }
        });
        presets.container.add_css_class("nd-tabular");
        presets_row.trailing.append(&presets.container);
        container.append(&presets_row.root);
        body.append(&container);
        let summary = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let current = caption("");
        current.set_hexpand(true);
        current.add_css_class("nd-user-content");
        summary.append(&current);
        let undo = make_pill_button(tr(loc, "撤销 DNS 更改", "Undo DNS change"), false);
        undo.set_valign(gtk4::Align::Center);
        let weak = view.clone();
        undo.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.review(None);
            }
        });
        summary.append(&undo);
        body.append(&summary);
        let message = caption("");
        body.append(&message);
        Self {
            container: container.downgrade(),
            interfaces: interfaces.downgrade(),
            targets: targets.downgrade(),
            scopes: scopes.downgrade(),
            presets: presets.downgrade(),
            refresh: refresh.downgrade(),
            current: current.downgrade(),
            message: message.downgrade(),
            undo: undo.downgrade(),
        }
    }

    pub(super) fn mapped(&self) -> bool {
        self.container.upgrade().is_some_and(|w| w.is_mapped())
    }

    pub(super) fn replace_targets(
        &self,
        entries: &[DnsDevice],
        selected: Option<usize>,
        loc: UiLocale,
    ) {
        if let Some(dropdown) = self.targets.upgrade() {
            let labels: Vec<_> = entries.iter().map(copy::device).collect();
            let mut names = vec![copy::choose(loc)];
            names.extend(labels.iter().map(String::as_str));
            dropdown.set_model(Some(&gtk4::StringList::new(&names)));
            dropdown.set_selected(selected.map_or(0, |idx| idx as u32 + 1));
        }
    }

    pub(super) fn set_available(&self, ready: bool, options: bool, loaded: bool) {
        if let Some(dropdown) = self.targets.upgrade() {
            dropdown.set_sensitive(ready && options);
        }
        if let Some(refresh) = self.refresh.upgrade() {
            refresh.set_sensitive(ready);
        }
        self.scopes.set_sensitive(ready && loaded);
        self.presets.set_sensitive(ready && loaded);
    }

    pub(super) fn set_preset(
        &self,
        preset: DnsPreset,
        ready: bool,
        result: Option<Result<DnsChange, DnsIssue>>,
        loc: UiLocale,
    ) {
        let hint = match result.as_ref() {
            Some(Err(issue)) => copy::issue(*issue, loc),
            _ => dns_preset_tooltip(preset, loc),
        };
        self.presets
            .set_option_sensitive(preset, ready && matches!(result, Some(Ok(_))));
        self.presets.set_option_tooltip(preset, Some(hint));
    }

    pub(super) fn details(
        &self,
        review: Option<&DnsReview>,
        scope: DnsScope,
        inverse: Option<&DnsChange>,
        ready: bool,
        loc: UiLocale,
    ) {
        if let Some(label) = self.current.upgrade() {
            let contents = review
                .map(|r| copy::summary(r, scope, loc))
                .unwrap_or_default();
            label.set_text(&contents);
            label.set_visible(!contents.is_empty());
        }
        if let Some(undo) = self.undo.upgrade() {
            let valid = review
                .zip(inverse)
                .is_some_and(|(review, undo)| review.accepts(undo));
            undo.set_visible(valid);
            undo.set_sensitive(valid && ready);
            undo.set_tooltip_text(inverse.map(|change| copy::scope(change.scope(), loc)));
        }
    }

    pub(super) fn say(&self, text: &str) {
        if let Some(label) = self.message.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }
}
