//! Native package details for a single managed application. Only resolve ownership
//! when the popover is shown. An unowned launcher or unavailable package manager
//! never disables the login, GPU or CPU controls. All filesystem probes run off GTK.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InstalledPackageInfo, probe_desktop_package};

use super::sanitize::sanitize_display_text;
use crate::domains::packages_security::package_actions::{Request, remove_button};
use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, clear_box_children, configure_ellipsize};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

fn package_caption(name: &str, packages: &[InstalledPackageInfo]) -> String {
    let mut text = name.to_owned();
    if let Some(pkg) = packages.iter().find(|p| p.name == name) {
        let version = sanitize_display_text(&pkg.version, 100);
        if !version.is_empty() {
            text.push_str(&format!("  {version}"));
        }
        if pkg.installed_size_bytes > 0 {
            text.push_str(&format!(
                " · {}",
                format_bytes_compact(pkg.installed_size_bytes)
            ));
        }
    }
    text
}

pub(super) fn build(
    path: &Path,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-inset");
    let path = path.to_owned();
    let (shared, hooks, rt, coord) = (shared.clone(), hooks.clone(), rt.clone(), coord.clone());
    let generation = Rc::new(Cell::new(0_u64));
    row.connect_map(move |card| {
        // A popover can survive dismissal. Re-query on the next map because package
        // ownership can change in another application while Studio remains open.
        let current = generation.get().wrapping_add(1);
        generation.set(current);
        let generation = Rc::clone(&generation);
        clear_box_children(card);
        let labels = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        labels.set_hexpand(true);
        let heading = gtk4::Label::new(Some(tr(loc, "所属软件包", "Owning package")));
        heading.set_xalign(0.0);
        heading.add_css_class("nd-row-title");
        labels.append(&heading);
        let caption = gtk4::Label::new(Some(tr(loc, "正在查询…", "Checking…")));
        caption.add_css_class("nd-caption");
        caption.set_xalign(0.0);
        configure_ellipsize(&caption, 28);
        labels.append(&caption);
        card.append(&labels);

        let path = path.clone();
        let card = card.downgrade();
        let caption = caption.downgrade();
        let (state, hooks, runtime, scope) =
            (shared.clone(), hooks.clone(), rt.clone(), coord.clone());
        coord.spawn_scoped(
            &rt,
            async move { probe_desktop_package(&path).await },
            move |result| {
                let (Some(card), Some(caption)) = (card.upgrade(), caption.upgrade()) else {
                    return;
                };
                if generation.get() != current || !card.is_mapped() {
                    return;
                }
                match result {
                    Ok(Some(owner)) => {
                        let text = package_caption(owner.name(), &state.installed_pkgs.borrow());
                        caption.add_css_class("nd-user-content");
                        caption.set_label(&text);
                        caption.set_tooltip_text(Some(&text));
                        card.append(&remove_button(
                            Request::Desktop(owner),
                            &runtime,
                            &scope,
                            &state,
                            &hooks,
                            loc,
                        ));
                    }
                    Ok(None) => caption.set_label(tr(
                        loc,
                        "未找到对应的系统软件包",
                        "No matching system package",
                    )),
                    Err(_) => caption.set_label(tr(
                        loc,
                        "暂时无法查询软件包",
                        "Package lookup unavailable",
                    )),
                }
            },
        );
    });
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_owner_uses_only_its_own_metadata_and_sanitizes_version() {
        let packages = [InstalledPackageInfo {
            name: "viewer-plus".into(),
            version: "1.2\u{202e}.3\nrc".into(),
            description: String::new(),
            installed_size_bytes: 1024 * 1024,
            explicit: true,
            foreign: false,
            orphan: false,
        }];
        assert_eq!(package_caption("viewer", &packages), "viewer");
        assert_eq!(
            package_caption("viewer-plus", &packages),
            "viewer-plus  1.2.3 rc · 1.0MiB"
        );
    }
}
