//! Final review for the Wi-Fi radio or one private, temporary session.
//! A password widget is created only for a verified first-time connection.
//! No password, pasted text or service error is included in status copy,
//! history, Shell messages or a clipboard write.

use super::super::{
    helpers::security_badge_str,
    prompt::Prompt,
    wifi_actions::{Proposal, WirelessCard},
};
use gtk4::{glib::translate::ToGlibPtr, prelude::*};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WifiSecurity,
    net_advanced::profiles::{
        Issue,
        wifi::{Hotspot, Passphrase},
    },
};
/// These borrowed labels can render a review but carry no authority.
struct Target<'a> {
    ssid: &'a str,
    interface: &'a str,
    address: &'a str,
    security: WifiSecurity,
}

impl<'a> From<&'a Hotspot> for Target<'a> {
    fn from(target: &'a Hotspot) -> Self {
        Self {
            ssid: &target.summary().ssid,
            interface: target.interface(),
            address: target.address(),
            security: target.summary().security,
        }
    }
}

enum Preview<'a> {
    Power {
        enabling: bool,
        adapters: Vec<&'a str>,
    },
    Join {
        target: Target<'a>,
        password: bool,
    },
    Leave(Target<'a>),
}

impl<'a> From<&'a Proposal> for Preview<'a> {
    fn from(plan: &'a Proposal) -> Self {
        match plan {
            Proposal::Power(radio) => Self::Power {
                enabling: radio.enabling(),
                adapters: radio.devices().collect(),
            },
            Proposal::Join(join) => Self::Join {
                target: join.hotspot().into(),
                password: join.requires_passphrase(),
            },
            Proposal::Leave(leave) => Self::Leave(leave.hotspot().into()),
        }
    }
}

fn password(loc: UiLocale) -> gtk4::PasswordEntry {
    let prompt = tr(
        loc,
        "输入本次连接的密码",
        "Enter the passphrase for this connection",
    );
    let field = gtk4::PasswordEntry::builder()
        .placeholder_text(prompt)
        // Clearing the editable must also clear its history.
        .enable_undo(false)
        .show_peek_icon(false)
        .hexpand(true)
        .build();
    field.update_property(&[gtk4::accessible::Property::Label(prompt)]);
    field
}

fn take_secret(field: &gtk4::PasswordEntry) -> Result<Passphrase, Issue> {
    // EditableExt::text() allocates a normal GString. Borrow GTK's stable
    // pointer only until the owned zeroizing buffer is ready instead.
    // SAFETY: A live PasswordEntry implements GtkEditable. GTK owns a
    // NUL-terminated UTF-8 pointer until the next edit. This synchronous
    // scope invokes no GTK callbacks and exports only an owned copy.
    let result = unsafe {
        let ptr =
            gtk4::ffi::gtk_editable_get_text(field.upcast_ref::<gtk4::Editable>().to_glib_none().0);
        if ptr.is_null() {
            Err(Issue::BadPassphrase)
        } else {
            std::ffi::CStr::from_ptr(ptr)
                .to_str()
                .map_err(|_| Issue::BadPassphrase)
                .and_then(Passphrase::new)
        }
    };
    field.set_text("");
    result
}

fn review_copy(
    plan: &Preview<'_>,
    loc: UiLocale,
) -> (&'static str, &'static str, Option<&'static str>) {
    match plan {
        Preview::Power { enabling: true, .. } => (
            tr(loc, "开启无线网络？", "Turn on Wi-Fi?"),
            tr(
                loc,
                "此开关影响全部无线网卡。系统可能自动连接已保存的网络，并更改默认路由和域名解析。",
                "This affects all Wi-Fi adapters. The system may automatically join saved networks and change the default route and DNS.",
            ),
            Some(tr(
                loc,
                "我了解系统可能自动连接",
                "I understand saved networks may reconnect",
            )),
        ),
        Preview::Power { .. } => (
            tr(loc, "关闭无线网络？", "Turn off Wi-Fi?"),
            tr(
                loc,
                "关闭下列空闲网卡。若期间有设备连接，将取消操作。",
                "Turn off these idle Wi-Fi adapters. A new connection will cancel the change.",
            ),
            None,
        ),
        Preview::Join { target, .. } => (
            tr(loc, "临时连接此网络？", "Join this network temporarily?"),
            tr(
                loc,
                "仅限当前用户，不保存密码，不自动连接。断开后系统移除配置。连接可能改变默认路由和域名解析。部分网卡无法锁定指定接入点，连接后将核实实际接入点。",
                "For this user only. No saved password or autoconnect. The profile is removed on disconnect. Routing and DNS may change. Some adapters cannot lock to an access point. Studio will check the actual connection.",
            ),
            (target.security == WifiSecurity::Open).then_some(tr(
                loc,
                "我了解此网络未加密",
                "I understand this network is unencrypted",
            )),
        ),
        Preview::Leave(_) => (
            tr(
                loc,
                "断开并移除临时连接？",
                "Disconnect and remove the temporary profile?",
            ),
            tr(
                loc,
                "仅断开此临时会话，设备可能离线。系统会移除临时配置，无法恢复已中断的会话。下次连接可能需要重新输入密码。",
                "End only this session. The device may go offline. The temporary profile will be removed. Interrupted sessions cannot be restored. Rejoining may require the passphrase again.",
            ),
            Some(tr(
                loc,
                "我了解设备可能离线",
                "I understand the device may go offline",
            )),
        ),
    }
}

fn line(extra: &gtk4::Box, text: &str, user: bool) {
    let label = gtk4::Label::new(Some(text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(40);
    label.set_xalign(0.0);
    if user {
        label.add_css_class("nd-user-content");
    }
    extra.append(&label);
}

fn name(extra: &gtk4::Box, target: &Target<'_>, loc: UiLocale) {
    line(extra, target.ssid, true);
    line(
        extra,
        &format!("{} · {}", target.interface, target.address),
        true,
    );
    line(extra, security_badge_str(target.security, loc), false);
}

struct Form {
    dialog: libadwaita::AlertDialog,
    secret: Option<gtk4::PasswordEntry>,
    acknowledgement: Option<gtk4::CheckButton>,
}

fn build(plan: Preview<'_>, loc: UiLocale, undo: bool) -> Form {
    let (heading, body, warning) = review_copy(&plan, loc);
    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let mut secret = None;
    match &plan {
        Preview::Power { adapters, .. } => {
            for device in adapters {
                line(&extra, device, true);
            }
        }
        Preview::Join {
            target,
            password: required,
        } => {
            name(&extra, target, loc);
            if *required {
                let field = password(loc);
                extra.append(&field);
                secret = Some(field);
            }
        }
        Preview::Leave(target) => name(&extra, target, loc),
    }
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(&extra)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "apply",
        if undo {
            tr(loc, "撤销", "Undo")
        } else {
            tr(loc, "确认", "Confirm")
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    if matches!(&plan, Preview::Leave(_)) {
        dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
    }
    // Read only the character count from GtkText. Calling text() here
    // would allocate an ordinary string for every keystroke. The backend
    // still validates the complete, single-use value at submission.
    if let Some(field) = &secret
        && let Some(input) = field
            .delegate()
            .and_then(|v| v.downcast::<gtk4::Text>().ok())
    {
        dialog.set_response_enabled("apply", false);
        let weak = dialog.downgrade();
        input.connect_changed(move |input| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("apply", input.text_length() > 0);
            }
        });
    }
    let acknowledgement = warning.map(|label| {
        let check = gtk4::CheckButton::with_label(label);
        let weak = dialog.downgrade();
        dialog.set_response_enabled("apply", false);
        check.connect_toggled(move |check| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("apply", check.is_active());
            }
        });
        extra.append(&check);
        check
    });
    Form {
        dialog,
        secret,
        acknowledgement,
    }
}

impl Form {
    fn bind(
        self,
        prompt: &Prompt,
        current: impl FnOnce() -> bool + 'static,
        completed: impl FnOnce(Result<Option<Passphrase>, Issue>) + 'static,
    ) -> libadwaita::AlertDialog {
        let Self {
            dialog,
            secret,
            acknowledgement,
        } = self;
        let input = secret.clone();
        prompt.bind(&dialog, secret.as_ref(), move |response| {
            if response != "apply"
                || !current()
                || acknowledgement
                    .as_ref()
                    .is_some_and(|check| !check.is_active())
            {
                return;
            }
            completed(input.as_ref().map(take_secret).transpose());
        });
        dialog
    }
}

pub(in crate::domains::network_remote::wifi_interfaces) fn present_review(
    parent: &gtk4::Button,
    view: &WirelessCard,
    prompt: &Prompt,
    ticket: u64,
    plan: Proposal,
    undo: bool,
) {
    let form = build(Preview::from(&plan), view.loc, undo);
    let visit = view.clone();
    let card = view.clone();
    let dialog = form.bind(
        prompt,
        move || visit.current(ticket),
        move |result| match result {
            Ok(value) => card.commit(plan, value, undo),
            Err(_) => card.bad_secret(),
        },
    );
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests;
