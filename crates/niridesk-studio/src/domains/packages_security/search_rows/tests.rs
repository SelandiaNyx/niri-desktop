//! Synthetic GTK results and search events. Exercise immediate invalidation,
//! Enter, remap and close without invoking the installer or a launcher.

use super::*;

#[test]
fn edited_list_is_inert_until_rendered_and_enter_flushes_once() {
    crate::run_on_adw_test_thread(|| {
        if !gdk4::Display::default().is_some_and(|d| d.type_().name() == "GdkBroadwayDisplay") {
            return;
        }
        let window = gtk4::Window::new();
        let host = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        window.set_child(Some(&host));
        let search = gtk4::SearchEntry::new();
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let scroll = gtk4::ScrolledWindow::builder().child(&list).build();
        let locked = gtk4::Button::new();
        locked.set_sensitive(false);
        list.append(&locked);

        host.append(&search);
        host.append(&scroll);
        let done = Rendered::default();
        let hits = Rc::new(RefCell::new(Vec::new()));
        let render: Rc<dyn Fn()> = {
            let (entry, list, done, hits) = (
                search.downgrade(),
                list.downgrade(),
                done.clone(),
                hits.clone(),
            );
            Rc::new(move || {
                let (Some(entry), Some(list)) = (entry.upgrade(), list.upgrade()) else {
                    return;
                };
                let text = entry.text();
                hits.borrow_mut().push(text.to_string());
                done.complete(text, &entry, &list);
            })
        };
        render();
        let retired = Rc::new(std::cell::Cell::new(0usize));
        let previous = retired.clone();
        done.bind(&search, &list, render, move || {
            previous.set(previous.get() + 1)
        });
        window.present();
        assert!(list.is_sensitive() && search.is_mapped());
        search.set_text("a");
        search.set_text("ab");
        assert!(!list.is_sensitive());
        search.emit_activate();
        assert!(list.is_sensitive());
        search.emit_by_name::<()>("search-changed", &[]);
        assert_eq!(hits.take(), ["", "ab"]);
        search.set_text("");
        search.emit_activate();
        assert_eq!(hits.take(), [""]);
        assert!(list.is_sensitive());
        assert!(!locked.is_sensitive());
        assert!(retired.get() > 0);
        // The native delay may elapse after the page is gone. It must
        // not recreate controls behind the selected page. On remap use
        // the final text once, even after more edits while hidden.
        search.set_text("in flight");
        host.set_visible(false);
        search.emit_by_name::<()>("search-changed", &[]);
        assert!(hits.borrow().is_empty());
        search.set_text("last query");
        host.set_visible(true);
        assert!(!list.is_sensitive());
        let drain = || {
            for _ in 0..128 {
                if !glib::MainContext::default().iteration(false) {
                    break;
                }
            }
        };
        drain();
        assert_eq!(hits.take(), ["last query"]);
        assert!(list.is_sensitive() && !locked.is_sensitive());
        // Clearing emits search-changed synchronously. Destroy before
        // the idle can run. Neither pending nor late signals may render.
        search.set_text("");
        search.emit_by_name::<()>("search-changed", &[]);
        assert!(done.pending.borrow().is_some());
        window.destroy();
        drain();
        assert!(done.pending.borrow().is_none() && hits.borrow().is_empty());
        eprintln!("BROWSER_INPUT_VERIFIED");
    });
}
