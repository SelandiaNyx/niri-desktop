//! Isolated GTK and pure search fixtures. The read-only preview does
//! not read /proc or /etc, start a command, or request authorization.

use super::*;
use niridesk_sys::{ModuleError, parse_proc_modules};

#[test]
fn runtime_search_includes_holders_and_memory_ordering() {
    let modules =
        parse_proc_modules("storage 1024 1 storage_client, Live 0x0\nvideo 4096 0 - Live 0x0\n");
    let found = rows::matching(&modules, "storage_client", ModuleSortMode::Name);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1.name, "storage");
    let sorted = rows::matching(&modules, "", ModuleSortMode::MemoryDesc);
    assert_eq!(sorted[0].1.name, "video");
}

#[test]
fn errors_are_actionable_in_both_locales() {
    use ModuleError::*;
    for error in [
        RuntimeUnavailable,
        Unreadable,
        Unsupported,
        InvalidName,
        Protected,
        InUse,
        Conflict,
        NoChange,
        Limit,
        NoUndo,
        ReadOnly,
    ] {
        for loc in UiLocale::ALL {
            let text = copy::error_text(loc, error);
            assert!(!text.is_empty());
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, text),
                Ok(()),
                "{text}"
            );
        }
    }
}

#[test]
fn preview_disables_mutations_and_drops_without_retaining_the_root() {
    crate::run_on_adw_test_thread(|| {
        let overlay = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            overlay.clone(),
            niridesk_ipc::StudioTab::ConfigsAudit,
        );
        let (rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let hooks = ConfigsAuditHooks::new(gtk4::Label::new(None));
            let card = build_kernel_modules_card(&rt, &coord, &hooks, loc);
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            let diff = review::diff_view(loc, &"a".repeat(4096))
                .measure(gtk4::Orientation::Horizontal, -1)
                .0;
            let (root, controls) = widgets::build_card_widgets(true, loc);
            for policy in POLICIES {
                let panel = controls.panel(policy);
                assert!(!panel.entry.is_sensitive());
                assert!(!panel.add_btn.is_sensitive());
                assert!(!panel.undo_btn.is_sensitive());
            }
            let sample = parse_proc_modules("nvme_core 12288 20 nvme,other, Live 0x0\n");
            let row = rows::module_info(&sample[0], loc);
            let row_width = row.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Module controls {loc:?} {width}px, diff {diff}px, row info {row_width}px");
            assert!(width <= 728);
            assert!(diff <= 410);
            assert!(row_width <= 430);
            let weak = card.downgrade();
            drop(card);
            drop(root);
            assert!(weak.upgrade().is_none());
        }
    });
}
