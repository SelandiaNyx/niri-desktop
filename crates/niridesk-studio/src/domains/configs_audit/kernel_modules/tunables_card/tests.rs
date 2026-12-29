//! Bilingual draft, width and widget-lifetime checks. Synthetic snapshots
//! have no backend handle and cannot open an authorization dialog. A real
//! display is used in the isolated Broadway suite, with no user settings.

use super::*;
use Field::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::kernel_tunables::Reading;

fn fixture(group: Group, scale: Option<u32>) -> Snapshot {
    let live = group
        .fields()
        .iter()
        .map(|&field| {
            let raw = match field {
                Swappiness => "110",
                MapCount => "1048576",
                CachePressure => "80",
                Enabled => "always [madvise] never",
                Defrag => "always defer [defer+madvise] madvise never",
            };
            Reading::parse(
                field,
                (3, 15),
                raw,
                if field == CachePressure { scale } else { None },
            )
            .unwrap()
        })
        .collect();
    let available = group
        .fields()
        .iter()
        .flat_map(|&f| [(Scope::Live, f), (Scope::Startup, f)])
        .collect();
    Snapshot {
        source: None,
        group,
        live,
        saved: vec![],
        available,
        issues: vec![],
        undo: vec![Scope::Startup],
    }
}

#[test]
fn bilingual_labels_and_presets_cover_supported_modes_and_ranges() {
    for loc in UiLocale::ALL {
        let check = |s: &str| validate_single_language_copy(loc, s).unwrap();
        for scope in [Scope::Live, Scope::Startup] {
            for undo in [false, true] {
                check(labels::done(scope, undo, loc));
                check(labels::action(scope, undo, loc));
            }
        }
        for issue in [
            Issue::Unavailable,
            Issue::Unsupported,
            Issue::ReadOnly,
            Issue::Invalid,
            Issue::NoChange,
            Issue::NoUndo,
            Issue::Changed,
            Issue::NoHelper,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unverified,
        ] {
            check(labels::problem(issue, loc));
        }
        for group in Group::ALL {
            check(labels::name(group, loc));
            let choices = widgets::choices(group, loc);
            assert_eq!(choices.len(), if group == Group::HugePages { 3 } else { 2 });
            for (name, edit) in choices {
                check(name);
                for (field, value) in edit.changes() {
                    assert!(field.accepts(value));
                    check(&labels::value(field, value, loc));
                }
            }
            for &field in group.fields() {
                check(labels::field(field, loc));
                check(labels::hint(field, loc));
                for value in field.tokens() {
                    check(&labels::value(field, value, loc));
                }
                for raw in [
                    "unavailable",
                    "10\n",
                    "1\u{202e}",
                    "a[bad]",
                    "[madvise]",
                    "超出",
                ] {
                    let label = labels::value(field, raw, loc);
                    check(&label);
                    assert_ne!(label, raw);
                }
            }
        }
    }
}

#[test]
fn exact_presets_retain_the_two_separate_kernel_controls() {
    let choices = widgets::choices(Group::HugePages, UiLocale::EnUs);
    for ((_, edit), (a, b)) in choices.iter().zip([
        ("madvise", "defer+madvise"),
        ("always", "madvise"),
        ("never", "never"),
    ]) {
        assert_eq!(
            edit.changes().collect::<Vec<_>>(),
            vec![(Enabled, a), (Defrag, b)]
        );
    }
    let choices = widgets::choices(Group::VirtualMemory, UiLocale::EnUs);
    for ((_, edit), (maps, cache)) in choices.iter().zip([("262144", "100"), ("1048576", "50")]) {
        assert_eq!(
            edit.changes().collect::<Vec<_>>(),
            vec![(Swappiness, "60"), (MapCount, maps), (CachePressure, cache)]
        );
    }
}

#[test]
fn memory_controls_bilingual_selection_drift_and_release() {
    crate::run_on_adw_test_thread(|| {
        let overlay = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            overlay.clone(),
            niridesk_ipc::StudioTab::ConfigsAudit,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        let hooks = ConfigsAuditHooks::new(gtk4::Label::new(None));
        for loc in UiLocale::ALL {
            for group in Group::ALL {
                rt.read_only_mode = true;
                let (card, v) = assemble(group, &rt, &coord, &hooks, loc);
                v.present(fixture(group, Some(100)));
                v.ui.presets[1].0.emit_clicked();
                assert!(
                    !v.dirty() && !v.ui.apply_now.is_sensitive() && !v.ui.undo_boot.is_sensitive()
                );
                drop(v);
                drop(card);
                rt.read_only_mode = false;
                let (card, v) = assemble(group, &rt, &coord, &hooks, loc);
                let ui = &v.ui;
                v.present(fixture(group, Some(100)));
                assert!(ui.undo_boot.is_sensitive() && !ui.undo_now.is_visible());
                assert!(!ui.review.is_visible() && !ui.actions.is_visible());
                assert!(ui.saved.text().contains(labels::missing(loc)));
                validate_single_language_copy(loc, &ui.current.text()).unwrap();
                let normal = card.measure(gtk4::Orientation::Horizontal, -1).0;
                ui.details.set_expanded(true);
                ui.presets[1].0.emit_clicked();
                assert!(v.dirty() && ui.apply_now.is_sensitive() && ui.save.is_sensitive());
                assert!(!ui.previous.is_visible());
                validate_single_language_copy(loc, &ui.draft.text()).unwrap();
                let expanded = card.measure(gtk4::Orientation::Horizontal, -1).0;
                ui.apply_now.emit_clicked();
                assert!(v.gate.idle() && v.review.borrow().is_none());
                ui.discard.emit_clicked();
                assert!(!v.dirty());
                if group == Group::VirtualMemory {
                    let Input::Decimal(entry) = &ui.controls[0].input else {
                        panic!("missing entry")
                    };
                    for value in ["201", "1x", "000", "-1", "30\n40", ""] {
                        entry.set_text(value);
                        assert!(
                            !ui.apply_now.is_sensitive() && !ui.save.is_sensitive(),
                            "{value:?}"
                        );
                    }
                    entry.set_text("110");
                    assert!(!ui.apply_now.is_sensitive() && ui.save.is_sensitive());
                    entry.set_text("30");
                    assert_eq!(
                        v.draft().unwrap().changes().collect::<Vec<_>>(),
                        vec![(Swappiness, "30")]
                    );
                    v.present(fixture(group, Some(200)));
                    assert!(!ui.presets[0].0.is_sensitive() && entry.is_sensitive());
                    let mut partial = fixture(group, None);
                    partial.live.retain(|r| r.field() != Swappiness);
                    partial.available.retain(|(_, f)| *f != Swappiness);
                    v.present(partial);
                    assert!(!entry.is_sensitive() && ui.controls[1].selected.is_sensitive());
                    assert_eq!(
                        entry.placeholder_text().as_deref(),
                        Some(labels::unavailable(loc))
                    );
                } else {
                    let Input::Mode(menu) = &ui.controls[0].input else {
                        panic!("missing menu")
                    };
                    menu.set_selected(2);
                    assert_eq!(
                        v.draft().unwrap().changes().collect::<Vec<_>>(),
                        vec![(Enabled, "never")]
                    );
                    ui.presets[0].0.emit_clicked();
                    assert!(!ui.apply_now.is_sensitive() && ui.save.is_sensitive());
                    let mut older = fixture(group, None);
                    older.live[1] =
                        Reading::parse(Defrag, (3, 15), "always [madvise] never", None).unwrap();
                    v.present(older);
                    assert!(!ui.presets[0].0.is_sensitive() && ui.presets[1].0.is_sensitive());
                    let mut offline = fixture(group, None);
                    offline.live.clear();
                    offline.available.clear();
                    v.present(offline);
                    let item = menu
                        .selected_item()
                        .and_downcast::<gtk4::StringObject>()
                        .unwrap();
                    assert_eq!(item.string(), labels::unavailable(loc));
                    validate_single_language_copy(loc, &item.string()).unwrap();
                    assert!(!menu.is_sensitive() && !v.dirty());
                    assert!(!ui.apply_now.is_sensitive() && !ui.save.is_sensitive());
                    v.present(fixture(group, None));
                    assert_ne!(
                        menu.selected_item()
                            .and_downcast::<gtk4::StringObject>()
                            .unwrap()
                            .string(),
                        item.string()
                    );
                }
                v.present(fixture(group, Some(100)));
                ui.presets[1].0.emit_clicked();
                v.mark_stale();
                assert!(v.dirty() && !ui.save.is_sensitive() && !ui.apply_now.is_sensitive());
                assert!(ui.discard.is_sensitive());
                ui.approve
                    .set_label(labels::action(Scope::Startup, true, loc));
                ui.review.set_visible(true);
                let review = card.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!(
                    "Memory {group:?} {loc:?} normal={normal} expanded={expanded} review={review}"
                );
                assert!(normal <= 728 && expanded <= 728 && review <= 728);
                let weak = Rc::downgrade(&v);
                drop(v);
                drop(card);
                assert!(weak.upgrade().is_none());
            }
        }
    });
}
