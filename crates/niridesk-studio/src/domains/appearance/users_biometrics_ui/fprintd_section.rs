//! Reader status, optional enrollment count and passive local rule evidence.
//! This section never asks for authentication or modifies policy. Explicit
//! enrollment inspection and stale-result checks belong to the parent card.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::FprintdPosture;
use niridesk_sys::passkey::FingerprintStatus as Reader;

use crate::domains::{clear_box_children, pam_evidence};

pub(super) fn format_fprintd_summary(loc: UiLocale, fp: &FprintdPosture) -> String {
    let pam = if fp.pam_module_installed {
        tr(loc, "已检测到", "detected")
    } else {
        tr(loc, "未核实", "not verified")
    };
    let status = match fp.fingerprint {
        Reader::Count(count) => match loc {
            UiLocale::ZhCn => format!("默认设备已录入 {count} 枚指纹"),
            UiLocale::EnUs => {
                let noun = if count == 1 { "finger" } else { "fingers" };
                format!("Default reader has {count} enrolled {noun}")
            }
        },
        Reader::NoReader => tr(
            loc,
            "未检测到默认指纹设备",
            "No default fingerprint reader detected",
        )
        .into(),
        Reader::Stopped => tr(
            loc,
            "指纹服务未运行，未查询录入信息",
            "Fingerprint service stopped. Enrollment not checked",
        )
        .into(),
        Reader::Running => tr(
            loc,
            "指纹服务运行中，未查询录入信息",
            "Fingerprint service running. Enrollment not checked",
        )
        .into(),
        Reader::Unknown => tr(loc, "无法核实指纹状态", "Fingerprint status unknown").into(),
    };
    match loc {
        UiLocale::ZhCn => format!("{status}。认证模块{pam}"),
        UiLocale::EnUs => format!("{status}. Authentication module {pam}"),
    }
}

pub(super) fn populate_fprintd_section(
    summary: &gtk4::Label,
    list: &gtk4::Box,
    fp: &FprintdPosture,
    loc: UiLocale,
) {
    clear_box_children(list);
    summary.set_text(&format_fprintd_summary(loc, fp));
    list.append(&pam_evidence::read_only(loc));
    for (title, service, state) in [
        (
            tr(loc, "解锁屏幕", "Screen unlock"),
            "niridesk-lock",
            fp.lock,
        ),
        (tr(loc, "登录账户", "Sign-in"), "greetd", fp.greetd),
        (
            tr(loc, "管理员授权", "Administrator authorization"),
            "polkit-1",
            fp.polkit,
        ),
    ] {
        list.append(&pam_evidence::row(loc, title, service, state));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::PamRuleState;

    fn assert_passive(node: &gtk4::Widget, loc: UiLocale) {
        if let Some(label) = node.downcast_ref::<gtk4::Label>() {
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, &label.text()),
                Ok(())
            );
        }
        assert!(!node.is::<gtk4::Switch>() && !node.is::<gtk4::Button>());
        let mut child = node.first_child();
        while let Some(widget) = child {
            assert_passive(&widget, loc);
            child = widget.next_sibling();
        }
    }

    #[test]
    fn narrow_legacy_rows_have_no_actions_even_when_module_is_present() {
        crate::run_on_adw_test_thread(|| {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let list = crate::domains::build_list();
                let summary = gtk4::Label::new(None);
                let posture = FprintdPosture {
                    pam_module_installed: true,
                    fingerprint: Reader::Count(2),
                    greetd: PamRuleState::LegacyFingerprint,
                    polkit: PamRuleState::Includes,
                    lock: PamRuleState::EarlySuccess,
                };
                for _ in 0..2 {
                    populate_fprintd_section(&summary, &list, &posture, loc);
                    assert_eq!(list.observe_children().n_items(), 4);
                    assert_passive(list.upcast_ref(), loc);
                }
                let min = list.measure(gtk4::Orientation::Horizontal, -1).0;
                let height = list.measure(gtk4::Orientation::Vertical, 350).0;
                eprintln!("Fingerprint rules {loc:?}: minimum {min}, height at 350px {height}");
                assert!(min <= 350 && height > 0);
            }
        });
    }
}
