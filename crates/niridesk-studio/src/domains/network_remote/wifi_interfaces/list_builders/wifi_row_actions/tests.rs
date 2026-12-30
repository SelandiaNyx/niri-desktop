//! Exercise the real GTK inputs and response path with synthetic labels.
//! Only the test callback observes completion. No network command exists.
use super::super::super::review_tests::{Host, button, find, until};
use super::*;
use std::{cell::Cell, rc::Rc};

#[test]
fn password_widget_transfers_once_and_clears_on_error() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let field = password(loc);
            assert!(!field.shows_peek_icon());
            assert!(!field.enables_undo());
            field.set_text("fixture-passphrase");
            assert!(take_secret(&field).is_ok());
            assert!(field.text().is_empty());
            field.set_text(&"x".repeat(256));
            assert_eq!(take_secret(&field).err(), Some(Issue::BadPassphrase));
            assert!(field.text().is_empty());
            eprintln!("WIFI_PASSWORD_GTK_COMPLETED");
        }
    });
}

fn target(security: WifiSecurity) -> Target<'static> {
    Target {
        ssid: "<Shared & guest>",
        interface: "synthetic-wifi",
        address: "02:00:00:00:00:42",
        security,
    }
}

fn secured(loc: UiLocale) -> Form {
    build(
        Preview::Join {
            target: target(WifiSecurity::Wpa3),
            password: true,
        },
        loc,
        false,
    )
}

#[test]
fn password_clears_on_cancel_withdrawal_stale_response_and_single_delivery() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            for attempt in ["cancel", "stale", "leave-page", "apply", "invalid"] {
                let slot = Prompt::default();
                let form = if attempt == "apply" {
                    build(
                        Preview::Join {
                            target: target(WifiSecurity::Wpa2),
                            password: true,
                        },
                        loc,
                        false,
                    )
                } else {
                    secured(loc)
                };
                let input = form.secret.clone().unwrap();
                let calls = Rc::new(Cell::new(0));
                let delivered = Rc::new(Cell::new(None));
                let count = calls.clone();
                let result = delivered.clone();
                let dialog = form.bind(
                    &slot,
                    move || attempt != "stale",
                    move |value| {
                        count.set(count.get() + 1);
                        result.set(Some(value.map(|pass| pass.is_some())));
                    },
                );
                let weak = dialog.downgrade();
                host.show(&dialog);
                let fields = find::<gtk4::PasswordEntry>(&dialog);
                assert_eq!(fields.len(), 1);
                assert!(!input.shows_peek_icon() && !input.enables_undo());
                assert!(input.text().is_empty());
                assert!(!dialog.is_response_enabled("apply"));
                if attempt == "invalid" {
                    input.set_text(&"x".repeat(256));
                } else {
                    input.set_text("fixture-passphrase");
                }
                assert!(dialog.is_response_enabled("apply"));
                for label in find::<gtk4::Label>(&dialog) {
                    assert!(!label.text().contains("fixture-passphrase"));
                }
                assert!(!dialog.body().contains("fixture-passphrase"));
                match attempt {
                    "cancel" => button(&dialog, tr(loc, "取消", "Cancel")).emit_clicked(),
                    "leave-page" => slot.withdraw(),
                    _ => button(&dialog, tr(loc, "确认", "Confirm")).emit_clicked(),
                }
                assert!(input.text().is_empty());
                host.dismissed();
                // Repeated signals may not retrieve the passphrase or submit again.
                dialog.emit_by_name::<()>("response", &[&"apply"]);
                let accepted = matches!(attempt, "apply" | "invalid");
                assert_eq!(calls.get(), usize::from(accepted));
                let expected = match attempt {
                    "apply" => Some(Ok(true)),
                    "invalid" => Some(Err(Issue::BadPassphrase)),
                    _ => None,
                };
                assert_eq!(delivered.get(), expected);
                drop(dialog);
                until(|| weak.upgrade().is_none());
            }
            eprintln!("WIFI_SECRET_LIFETIME_GTK_COMPLETED");
        }
    });
}

#[test]
fn new_review_cancels_pending_secret_without_consuming_the_replacement() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            let slot = Prompt::default();
            let first = secured(loc);
            let password = first.secret.clone().unwrap();
            let called = Rc::new(Cell::new(0));
            let old = called.clone();
            let previous = first.bind(&slot, || true, move |_| old.set(1));
            host.show(&previous);
            password.set_text("fixture-passphrase");
            let next = called.clone();
            let latest = secured(loc).bind(&slot, || true, move |_| next.set(2));
            assert!(password.text().is_empty());
            host.dismissed();
            host.show(&latest);
            let fields = find::<gtk4::PasswordEntry>(&latest);
            assert!(fields[0].text().is_empty());
            fields[0].set_text("fixture-passphrase");
            previous.emit_by_name::<()>("response", &[&"apply"]);
            assert_eq!(called.get(), 0);
            assert!(!fields[0].text().is_empty());
            button(&latest, tr(loc, "确认", "Confirm")).emit_clicked();
            assert_eq!(called.get(), 2);
            assert!(fields[0].text().is_empty());
            host.dismissed();
        }
    });
}

#[test]
fn multi_radio_and_temporary_reviews_require_independent_consent() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            for (display, needs_check, undo, identifiers) in [
                (
                    Preview::Power {
                        enabling: true,
                        adapters: vec!["synthetic-a", "synthetic-b"],
                    },
                    true,
                    false,
                    2,
                ),
                (
                    Preview::Power {
                        enabling: false,
                        adapters: vec!["synthetic-b"],
                    },
                    false,
                    true,
                    1,
                ),
                (
                    Preview::Join {
                        target: target(WifiSecurity::Open),
                        password: false,
                    },
                    true,
                    false,
                    2,
                ),
                (
                    Preview::Join {
                        target: target(WifiSecurity::Owe),
                        password: false,
                    },
                    false,
                    false,
                    2,
                ),
                (Preview::Leave(target(WifiSecurity::Wpa2)), true, true, 2),
            ] {
                let leave = matches!(display, Preview::Leave(_));
                let radio = matches!(display, Preview::Power { .. });
                let form = build(display, loc, undo);
                assert!(form.secret.is_none());
                let slot = Prompt::default();
                let delivered = Rc::new(Cell::new(false));
                let success = delivered.clone();
                let dialog = form.bind(
                    &slot,
                    || true,
                    move |value| {
                        success.set(matches!(value, Ok(None)));
                    },
                );
                host.show(&dialog);
                assert!(find::<gtk4::PasswordEntry>(&dialog).is_empty());
                let extra = dialog.extra_child().unwrap();
                let values = find::<gtk4::Label>(&extra)
                    .into_iter()
                    .filter(|v| v.has_css_class("nd-user-content"))
                    .map(|v| v.text().to_string())
                    .collect::<Vec<_>>();
                assert_eq!(values.len(), identifiers);
                if !radio {
                    assert_eq!(values[0], "<Shared & guest>");
                    assert_eq!(values[1], "synthetic-wifi · 02:00:00:00:00:42");
                }
                if leave {
                    assert_eq!(
                        dialog.response_appearance("apply"),
                        libadwaita::ResponseAppearance::Destructive
                    );
                    assert!(
                        dialog
                            .body()
                            .contains(tr(loc, "无法恢复", "cannot be restored"))
                    );
                }
                let checks = find::<gtk4::CheckButton>(&extra);
                assert_eq!(checks.len(), usize::from(needs_check));
                assert_eq!(dialog.is_response_enabled("apply"), !needs_check);
                if needs_check {
                    checks[0].set_active(true);
                    assert!(dialog.is_response_enabled("apply"));
                    checks[0].set_active(false);
                    assert!(!dialog.is_response_enabled("apply"));
                    checks[0].set_active(true);
                }
                let apply = if undo {
                    tr(loc, "撤销", "Undo")
                } else {
                    tr(loc, "确认", "Confirm")
                };
                button(&dialog, apply).emit_clicked();
                assert!(delivered.get());
                host.dismissed();
            }
            eprintln!("WIFI_CONSENT_GTK_COMPLETED");
        }
    });
}

#[test]
fn disposed_review_also_clears_a_retained_password_entry() {
    crate::run_on_adw_test_thread(|| {
        let slot = Prompt::default();
        for loc in UiLocale::ALL {
            let form = secured(loc);
            let input = form.secret.clone().unwrap();
            input.set_text("fixture-passphrase");
            let dialog = form.bind(&slot, || true, |_| {});
            let weak = dialog.downgrade();
            drop(dialog);
            assert!(weak.upgrade().is_none());
            assert!(input.text().is_empty());
        }
    });
}
