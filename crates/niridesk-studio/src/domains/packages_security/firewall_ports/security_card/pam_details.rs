//! Read-only keyring evidence in the existing security card. Service
//! names identify the inspected files, not the effective login path.
//! An included stack is never treated as evidence of greeter isolation.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::KeyringPamStatus;

use crate::domains::{build_disclosure, build_list, pam_evidence};

pub(super) fn build(pam: &KeyringPamStatus, loc: UiLocale) -> gtk4::Box {
    let details = build_list();
    details.append(&pam_evidence::read_only(loc));
    let module = if pam.pam_module_installed {
        tr(
            loc,
            "检测到密钥环模块。自动解锁还需要登录密码，改密同步取决于系统设置。",
            "Keyring module detected. Automatic unlocking also requires a login password. Password synchronization depends on system policy.",
        )
    } else {
        tr(
            loc,
            "未能核实密钥环模块。无法确认自动解锁或密码同步。",
            "The keyring module could not be verified. Automatic unlocking and password synchronization are uncertain.",
        )
    };
    details.append(&pam_evidence::note(module));
    for (title, service, state) in [
        (
            tr(loc, "登录验证", "Sign-in authentication"),
            "greetd",
            pam.login_auth,
        ),
        (
            tr(loc, "登录会话", "Login session"),
            "greetd",
            pam.login_session,
        ),
        (
            tr(loc, "欢迎界面验证", "Greeter authentication"),
            "greetd-greeter",
            pam.greeter_auth,
        ),
        (
            tr(loc, "欢迎界面会话", "Greeter session"),
            "greetd-greeter",
            pam.greeter_session,
        ),
        (
            tr(loc, "更改密码", "Password changes"),
            "passwd",
            pam.password,
        ),
    ] {
        details.append(&pam_evidence::row(loc, title, service, state));
    }
    build_disclosure(
        tr(loc, "登录密钥环规则", "Login keyring rules"),
        Some(tr(loc, "只读", "Read-only")),
        false,
        &details,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::PamRuleState;

    #[test]
    fn keyring_rule_disclosure_is_read_only_and_narrow() {
        crate::run_on_adw_test_thread(|| {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let policy = KeyringPamStatus {
                    pam_module_installed: true,
                    login_auth: PamRuleState::Direct,
                    login_session: PamRuleState::Conditional,
                    greeter_auth: PamRuleState::Includes,
                    greeter_session: PamRuleState::Missing,
                    password: PamRuleState::Unknown,
                };
                let details = build(&policy, loc);
                let mut queue = vec![details.clone().upcast::<gtk4::Widget>()];
                let mut buttons = 0;
                while let Some(widget) = queue.pop() {
                    assert!(!widget.is::<gtk4::Switch>());
                    if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
                        assert_eq!(
                            niridesk_design::validate_single_language_copy(loc, &label.text()),
                            Ok(())
                        );
                    }
                    if widget.is::<gtk4::Button>() {
                        assert!(widget.is::<gtk4::ToggleButton>());
                        buttons += 1;
                    }
                    let mut child = widget.first_child();
                    while let Some(node) = child {
                        queue.push(node.clone());
                        child = node.next_sibling();
                    }
                }
                assert_eq!(buttons, 1);
                crate::domains::set_disclosure_expanded(&details, true);
                let min = details.measure(gtk4::Orientation::Horizontal, -1).0;
                let height = details.measure(gtk4::Orientation::Vertical, 350).0;
                eprintln!("Keyring details {loc:?}: minimum {min}, height at 350px {height}");
                assert!(min <= 350 && height > 0);
            }
        });
    }
}
