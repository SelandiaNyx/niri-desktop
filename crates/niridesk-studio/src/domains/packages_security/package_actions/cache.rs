//! Package cache cleanup stays inside Studio. State the retention policy explicitly:
//! paccache reapplies it after authentication, so the space estimate can change.
//! The review is plain, selectable text and shows all matched files and signatures.

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CacheCleanupPlan;

use crate::i18n_helpers::format_bytes_compact;

fn summary(count: usize, bytes: u64, loc: UiLocale) -> String {
    let size = format_bytes_compact(bytes);
    let keep = CacheCleanupPlan::KEEP;
    match loc {
        UiLocale::ZhCn => format!(
            "各保留最近 {keep} 个版本，预计删除 {count} 个旧安装包及对应签名，释放 {size}。已安装的软件不受影响。授权后按当时的缓存执行，删除后无法撤销。"
        ),
        UiLocale::EnUs => format!(
            "Keep the newest {keep} versions of each package. Removing {count} old archives and their signatures could free {size}. Installed apps stay intact. Cleanup uses the cache at authorization time and cannot be undone."
        ),
    }
}

pub(super) fn choose(
    parent: &gtk4::Window,
    plan: CacheCleanupPlan,
    loc: UiLocale,
    on_confirm: impl FnOnce(CacheCleanupPlan) + 'static,
) {
    use std::fmt::Write;
    let mut text = String::new();
    for (path, bytes) in plan.files() {
        let _ = writeln!(
            text,
            "{}   ·   {}",
            path.display(),
            format_bytes_compact(bytes)
        );
    }
    // A text view lays out visible lines on demand. Large caches must not allocate
    // a GTK label and several event handlers for every candidate file.
    let view = gtk4::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .build();
    view.add_css_class("nd-user-content");
    view.buffer().set_text(&text);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(155)
        .max_content_height(265)
        .propagate_natural_height(true)
        .child(&view)
        .build();
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "清理旧版本缓存？", "Remove old archives?"))
        .body(summary(plan.archive_count(), plan.bytes(), loc))
        .extra_child(&scroller)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("prune", tr(loc, "授权清理", "Clean up"));
    dialog.set_response_appearance("prune", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose(
        Some(parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "prune" {
                on_confirm(plan);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_includes_retention_and_estimate_in_each_language() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let body = summary(15, 1024 * 1024, loc);
            for token in [
                CacheCleanupPlan::KEEP.to_string(),
                "15".into(),
                "1.0MiB".into(),
            ] {
                assert!(body.contains(&token));
            }
            assert_eq!(niridesk_design::contains_cjk(&body), loc == UiLocale::ZhCn);
        }
    }
}
