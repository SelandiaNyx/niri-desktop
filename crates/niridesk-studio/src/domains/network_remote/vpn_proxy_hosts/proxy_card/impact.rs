//! Construct the session proxy confirmation using only a static file name,
//! allowlisted key names and boolean effects. This layer never receives
//! hostnames, URLs, credentials, paths to a home or raw drop-in contents.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::ProxyReview;

pub(super) fn warning(loc: UiLocale, partial: bool, bypass: bool) -> String {
    let mut text = String::new();
    if partial {
        text.push_str(tr(loc,
            "\n已保留变量名原有的大小写。部分应用只识别小写变量。",
            "\nExisting variable names keep their case. Some clients recognize only lowercase names."));
    }
    if bypass {
        text.push_str(tr(
            loc,
            "\n免代理列表包含通配符，支持它的应用会直接连接所有地址。",
            "\nThe wildcard bypasses the proxy for every destination in clients that support it.",
        ));
    }
    text
}

struct Preview<'a> {
    added: &'a [&'static str],
    changed: &'a [&'static str],
    removed: &'a [&'static str],
    creates: bool,
    deletes: bool,
    enabled: bool,
    credentials: bool,
    bypass: bool,
    partial: bool,
}

impl<'a> From<&'a ProxyReview> for Preview<'a> {
    fn from(plan: &'a ProxyReview) -> Self {
        Self {
            added: plan.added(),
            changed: plan.changed(),
            removed: plan.removed(),
            creates: plan.creates_file(),
            deletes: plan.removes_file(),
            enabled: plan.enabled(),
            credentials: plan.involves_credentials(),
            bypass: plan.bypasses_all(),
            partial: plan.has_single_alias(),
        }
    }
}

fn body(loc: UiLocale, view: Preview<'_>, undo: bool, discard: bool) -> String {
    let verb = if view.creates {
        tr(loc, "新建", "Create")
    } else if view.deletes {
        tr(loc, "移除", "Remove")
    } else if undo {
        tr(loc, "还原", "Restore")
    } else {
        tr(loc, "修改", "Edit")
    };
    let mut lines = vec![format!("{verb} · environment.d/60-niridesk-proxy.conf")];
    for (label, keys) in [
        (tr(loc, "新增", "Add"), view.added),
        (tr(loc, "修改", "Change"), view.changed),
        (tr(loc, "移除", "Remove"), view.removed),
    ] {
        if !keys.is_empty() {
            lines.push(format!("{label} · {}", keys.join(", ")));
        }
    }
    lines.push(if view.enabled {
        tr(loc, "将保存代理设置。", "Proxy settings will be saved.").into()
    } else {
        tr(
            loc,
            "此文件将不再指定代理地址。",
            "This file will no longer set proxy addresses.",
        )
        .into()
    });
    if undo {
        lines.push(
            tr(
                loc,
                "恢复上次变更前的文件和权限。",
                "Restore the previous file and permissions.",
            )
            .into(),
        );
    }
    if discard {
        lines.push(
            tr(
                loc,
                "尚未保存的输入将被舍弃。",
                "Unsaved input will be discarded.",
            )
            .into(),
        );
    }
    if view.credentials {
        lines.push(tr(loc,
            "代理凭据可能以明文保存在配置或撤销记录中，继承代理变量的程序也可读取凭据。",
            "Proxy credentials may be stored in plain text in the file or undo record. Programs that inherit them can read them.").into());
    }
    let scope = tr(
        loc,
        "仅影响重新登录后读取这些变量的用户服务。不会测试网络或切换正在运行的应用。",
        "Only user services that read these variables after login are affected. No network test or change to running apps is performed.",
    );
    lines.push(format!(
        "{scope}{}",
        warning(loc, view.partial, view.bypass)
    ));
    lines.join("\n")
}

pub(super) fn detail(loc: UiLocale, plan: &ProxyReview, undo: bool, discard: bool) -> String {
    body(loc, plan.into(), undo, discard)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirm_names_only_the_scoped_keys_and_explains_inheritance() {
        for loc in UiLocale::ALL {
            let preview = Preview {
                added: &["NO_PROXY"],
                changed: &["HTTP_PROXY"],
                removed: &["all_proxy"],
                creates: false,
                deletes: false,
                enabled: true,
                credentials: true,
                bypass: true,
                partial: true,
            };
            let text = body(loc, preview, true, true);
            for label in [
                "environment.d/60-niridesk-proxy.conf",
                "HTTP_PROXY",
                "NO_PROXY",
                "all_proxy",
            ] {
                assert_eq!(text.matches(label).count(), 1);
            }
            assert!(!text.contains("http_proxy") && !text.contains("://"));
            assert!(text.contains(tr(loc, "明文", "plain text")));
            assert!(text.contains(tr(loc, "通配符", "wildcard")));
            assert!(text.contains(tr(loc, "舍弃", "discarded")));
            assert_eq!(niridesk_design::contains_cjk(&text), loc == UiLocale::ZhCn);
        }
    }
}
