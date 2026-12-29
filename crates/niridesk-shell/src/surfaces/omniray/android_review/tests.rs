//! Simulated Android session observations only. No launcher, daemon, network
//! or application inventory is opened. The GTK fixture verifies single-use
//! consent across cancellation, stale probes and duplicate activations.

use super::*;
use tokio::sync::oneshot::error::TryRecvError;

fn launcher() -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: "Waydroid.desktop".into(),
        desktop_path: "/usr/share/applications/Waydroid.desktop".into(),
        name_en: "Android launcher".into(),
        name_zh: Some("安卓启动器".into()),
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: "waydroid".into(),
        exec_argv: vec!["waydroid".into()],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

#[test]
fn only_explicitly_reviewable_modes_have_a_launch_path() {
    use WaydroidMode::*;
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let active = [Idle, Frozen, Running].map(|mode| warning(mode, loc).unwrap());
        assert_ne!(active[0], active[1]);
        assert_ne!(active[1], active[2]);
        assert!(
            active
                .iter()
                .all(|s| !s.is_empty() && s.is_ascii() == (loc == UiLocale::EnUs))
        );
        for mode in [Missing, Unavailable, ServiceStopped, OtherSession] {
            assert!(warning(mode, loc).is_none());
        }
    }
}

#[test]
fn review_is_single_use_and_dismissal_invalidates_probes() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let window = gtk4::ApplicationWindow::builder().build();
        let revealer = gtk4::Revealer::new();
        window.set_child(Some(&revealer));
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let entry = gtk4::Entry::new();
        entry.set_text("android");
        card.append(&entry);
        let review = Review::attach(&window, &revealer, &card, &entry);
        let app = launcher();
        let mut first = review.begin(1, UiLocale::ZhCn, &app).unwrap();
        assert!(review.begin(2, UiLocale::EnUs, &app).is_none());
        assert!(!entry.is_sensitive());
        let old = review.page(1).unwrap();
        old.accept.emit_clicked();
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));
        old.cancel.emit_clicked();
        assert_eq!(first.try_recv(), Err(TryRecvError::Closed));
        assert!(entry.is_sensitive());
        assert_eq!(entry.text(), "android");

        let mut second = review.begin(3, UiLocale::EnUs, &app).unwrap();
        assert!(!review.ready(1, WaydroidMode::Running));
        assert!(!review.ready(3, WaydroidMode::Unavailable));
        assert!(review.ready(3, WaydroidMode::Frozen));
        old.cancel.emit_clicked();
        assert!(review.pending());
        let next = review.page(3).unwrap();
        next.accept.emit_clicked();
        next.accept.emit_clicked();
        assert_eq!(second.try_recv(), Ok(()));
        assert!(!next.accept.is_sensitive());
        assert!(review.dismiss_if(3, false));
        assert!(!review.dismiss_if(3, false));
        let mut closed = review.begin(4, UiLocale::ZhCn, &app).unwrap();
        review.dismiss(false);
        assert_eq!(closed.try_recv(), Err(TryRecvError::Closed));
        assert!(!review.ready(4, WaydroidMode::Running));
        let weak = Rc::downgrade(&review);
        drop(review);
        assert!(weak.upgrade().is_none());
        window.close();
    });
}
