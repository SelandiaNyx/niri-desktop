//! Shared presentation of local authentication rules on the fingerprint
//! and keyring cards. No file contents, effective-policy guesses, action
//! switches or callbacks. Technical service names stay separate from copy.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PamRuleState;

use super::build_list_row;

pub(super) fn note(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_width_chars(1);
    label
}

pub(super) fn read_only(loc: UiLocale) -> gtk4::Label {
    note(tr(
        loc,
        "本地规则只供查看。修改可能阻止登录，无法保证恢复。系统实际使用的服务和规则可能不同。",
        "Local rules are read-only. Edits could prevent login and recovery cannot be guaranteed. The system may use different services or rules.",
    ))
}

fn explanation(loc: UiLocale, state: PamRuleState) -> &'static str {
    use PamRuleState::*;
    match state {
        Unknown => tr(
            loc,
            "尚未核实本地规则。",
            "Local rules have not been verified.",
        ),
        SourceRejected => tr(
            loc,
            "文件无法安全读取，可能存在链接或权限问题。",
            "The file could not be read safely. Its links or permissions may be unsuitable.",
        ),
        Unsupported => tr(
            loc,
            "文件过大或规则格式无法识别。",
            "The file is too large or its rule syntax is not recognized.",
        ),
        Missing => tr(
            loc,
            "未找到本地文件，系统可能使用其他规则。",
            "No local file found. Other rules may apply.",
        ),
        Empty => tr(
            loc,
            "本地文件中没有生效的配置行。",
            "The local file has no uncommented rules.",
        ),
        NoDirectRule => tr(
            loc,
            "在此阶段未找到直接调用。",
            "No direct rule found for this step.",
        ),
        Includes => tr(
            loc,
            "此阶段引用其他规则，未展开检查。",
            "This step includes other rules that were not inspected.",
        ),
        Direct => tr(
            loc,
            "文件中有直接调用，未验证执行结果。",
            "A direct rule is present. Its effect has not been tested.",
        ),
        Conditional => tr(
            loc,
            "规则含条件、重复或自定义设置，无法判断效果。",
            "Conditional, repeated or custom rules make the effect uncertain.",
        ),
        EarlySuccess => tr(
            loc,
            "指纹验证成功后可能跳过后续检查。",
            "Fingerprint success may skip later checks.",
        ),
        LegacyFingerprint => tr(
            loc,
            "发现先前添加的指纹规则标记。验证成功后可能跳过后续检查。",
            "Found a marker for a previously added fingerprint rule. Success may skip later checks.",
        ),
    }
}

pub(super) fn row(
    loc: UiLocale,
    title: &str,
    name: &'static str,
    state: PamRuleState,
) -> gtk4::Widget {
    let caution = matches!(
        state,
        PamRuleState::EarlySuccess | PamRuleState::LegacyFingerprint
    );
    let icon = if caution {
        "dialog-warning-symbolic"
    } else {
        "document-properties-symbolic"
    };
    let row = build_list_row(Some(icon), title, Some(explanation(loc, state)), false);
    // Warnings must remain readable without hover, even in a narrow card.
    if let Some(sub) = &row.subtitle {
        sub.set_single_line_mode(false);
        sub.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        sub.set_wrap(true);
        sub.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        sub.set_tooltip_text(None);
    }
    let path = format!("/etc/pam.d/{name}");
    let service = gtk4::Label::new(Some(&path));
    service.set_max_width_chars(18);
    service.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
    service.set_tooltip_text(Some(&path));
    service.add_css_class("nd-caption");
    service.add_css_class("nd-user-content");
    row.trailing.append(&service);
    row.root
}

#[cfg(test)]
mod tests {
    use super::*;
    use PamRuleState::*;
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};

    #[test]
    fn every_observation_has_localized_non_promissory_copy() {
        for (loc, design) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            for state in [
                Unknown,
                SourceRejected,
                Unsupported,
                Missing,
                Empty,
                NoDirectRule,
                Includes,
                Direct,
                Conditional,
                EarlySuccess,
                LegacyFingerprint,
            ] {
                let message = explanation(loc, state);
                assert_eq!(validate_single_language_copy(design, message), Ok(()));
                assert!(!message.contains("enabled") && !message.contains("已启用"));
                assert!(!message.contains("installed") && !message.contains("已安装"));
            }
            assert_ne!(explanation(loc, Missing), explanation(loc, Unknown));
            assert_ne!(explanation(loc, Includes), explanation(loc, NoDirectRule));
            assert_ne!(
                explanation(loc, LegacyFingerprint),
                explanation(loc, Direct)
            );
        }
    }
}
