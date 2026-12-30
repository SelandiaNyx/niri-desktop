//! One GTK thread for Shell tests. Each job owns the application windows
//! it creates, including per-monitor layers and windows retained by GTK.
//! Never let an earlier test obscure another surface's frame clock. This
//! helper exists only in tests and cannot inspect other processes' windows.

use gtk4::prelude::*;
use std::time::{Duration, Instant};

pub(crate) fn init_gtk_test_display() -> bool {
    // GTK 4.22+ `gtk_init_check()` may return `Ok(())` even without a Wayland/X11 display,
    // leaving `gdk4::Display::default() == None` where widget/icon-theme calls SIGSEGV.
    gtk4::init().is_ok() && gdk4::Display::default().is_some()
}

pub(crate) fn run_on_gtk_test_thread<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> R {
    use std::sync::{OnceLock, mpsc};

    type GtkJob = Box<dyn FnOnce() + Send>;
    static GTK_THREAD: OnceLock<mpsc::Sender<GtkJob>> = OnceLock::new();

    let job_tx = GTK_THREAD.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<GtkJob>();
        std::thread::Builder::new()
            .name("niridesk-gtk-test".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("spawn dedicated GTK4 test thread");
        tx
    });

    let (res_tx, res_rx) = mpsc::channel();
    job_tx
        .send(Box::new(move || {
            let before = application_windows();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            // A failed assertion must clean up too. Keep the first failure
            // if both the user job and teardown report an error.
            let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                retire_created_windows(&before)
            }));
            let outcome = match (outcome, cleanup) {
                (Ok(_), Err(cause)) => Err(cause),
                (earlier, _) => earlier,
            };
            let _ = res_tx.send(outcome);
        }))
        .expect("dispatch job to GTK4 test thread");

    match res_rx.recv().expect("receive GTK4 test result") {
        Ok(val) => val,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn application_windows() -> Vec<gtk4::Window> {
    if !gtk4::is_initialized_main_thread() || gdk4::Display::default().is_none() {
        return Vec::new();
    }
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Window>().ok())
        .filter(|w| w.application().is_some())
        .collect()
}

fn retire_created_windows(before: &[gtk4::Window]) {
    // Closing the Rust coordinator alone cannot unregister every GTK
    // toplevel. A registered window can keep its application alive after
    // the local test handle disappears. Include mirrors and any auxiliary
    // layers created by an idle callback during retirement.
    let mut pending = Vec::new();
    let ctx = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = application_windows();
        pending.retain(|w| current.contains(w));
        for w in current {
            if before.contains(&w) || pending.contains(&w) {
                continue;
            }
            crate::surfaces::retire_and_destroy_transient_window(w.clone());
            pending.push(w);
        }
        if pending.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "GTK fixture kept {} application windows registered",
            pending.len()
        );
        if !ctx.iteration(false) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn test_applications_release_every_registered_toplevel_between_jobs() {
    // A retained ApplicationWindow reproduces the ownership edge even
    // without a layer-shell backend. Do not show a test panel on a desktop.
    let id = "org.niridesk.Shell.TestWindowLifetime";
    run_on_gtk_test_thread(move || {
        if !init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id(id)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        for _ in 0..3 {
            let _window = gtk4::ApplicationWindow::new(&app);
        }
        assert_eq!(app.windows().len(), 3);
    });
    run_on_gtk_test_thread(move || {
        assert!(!application_windows().iter().any(|w| {
            w.application()
                .and_then(|app| app.application_id())
                .as_deref()
                == Some(id)
        }));
    });
}
