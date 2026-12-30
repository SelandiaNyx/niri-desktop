//! Privacy-card picker over the already hydrated XDG catalog. Keep only
//! indexes into that snapshot. Dropping a selection discards its details
//! and invalidates all outstanding prompts, even on a same-ID republish.

use super::*;
use crate::domains::widgets_kit::build_compact_dropdown;
use niridesk_sys::text_sanitize::sanitize_single_line;

fn choices(apps: &[DesktopAppEntry], loc: UiLocale) -> Vec<(String, usize)> {
    let mut options = apps
        .iter()
        .enumerate()
        .filter_map(|(index, app)| {
            let id = candidate_id(app)?;
            let name = sanitize_single_line(app.localized_name(loc.as_code()), 48);
            Some((format!("{name} · {id}"), index))
        })
        .collect::<Vec<_>>();
    options.sort_unstable();
    options
}

pub(in crate::domains) fn chooser(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let root = section(loc);
    if rt.read_only_mode {
        root.append(&caption(tr(
            loc,
            "预览模式不读取权限。",
            "Preview does not load permissions.",
        )));
        return root;
    }
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    root.append(&content);
    let render: Rc<dyn Fn()> = {
        let (weak, rt, coord) = (content.downgrade(), rt.clone(), coord.clone());
        Rc::new(move || {
            let Some(content) = weak.upgrade() else {
                return;
            };
            clear_box_children(&content);
            let options = choices(&rt.applications.apps.borrow(), loc);
            if options.is_empty() {
                content.append(&caption(tr(
                    loc,
                    "当前应用列表中没有可核实的沙盒入口。",
                    "No supported Flatpak launchers in the current app list.",
                )));
                return;
            }
            let prompt = tr(loc, "选择一个沙盒应用", "Choose a Flatpak app");
            let labels = std::iter::once(prompt.to_owned())
                .chain(options.iter().map(|(name, _)| name.clone()))
                .collect::<Vec<_>>();
            let picker = build_compact_dropdown(&labels, 34);
            picker.update_property(&[gtk4::accessible::Property::Label(prompt)]);
            picker.set_enable_search(true);
            picker.set_selected(0);
            picker.add_css_class("nd-user-content");
            content.append(&picker);
            let selected = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            content.append(&selected);
            let (rt, coord) = (rt.clone(), coord.clone());
            let weak = selected.downgrade();
            picker.connect_selected_notify(move |picker| {
                let Some(selected) = weak.upgrade() else {
                    return;
                };
                clear_box_children(&selected);
                let Some((_, index)) = picker
                    .selected()
                    .checked_sub(1)
                    .and_then(|n| options.get(n as usize))
                else {
                    return;
                };
                if let Some(app) = rt.applications.apps.borrow().get(*index) {
                    selected.append(&controls(&rt, &coord, loc, app));
                }
            });
        })
    };
    rt.applications.catalog_changed.observe(&render);
    render();
    let lifetime = RefCell::new(Some(render));
    content.connect_destroy(move |_| {
        lifetime.take();
    });
    root
}
