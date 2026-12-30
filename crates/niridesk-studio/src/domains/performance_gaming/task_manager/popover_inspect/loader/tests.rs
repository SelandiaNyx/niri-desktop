//! Deterministic lifecycle tests. No process enumeration or actual I/O.

use super::{Completion, Requests};

#[test]
fn repeated_clicks_coalesce_and_unmapping_discards_the_retry() {
    let requests = Requests::default();
    let first = requests.begin().unwrap();
    for _ in 0..1000 {
        assert!(requests.begin().is_none());
    }
    assert!(matches!(requests.finish(first), Completion::Retry));
    let second = requests.begin().unwrap();
    assert!(matches!(requests.finish(second), Completion::Apply));

    let first = requests.begin().unwrap();
    assert!(requests.begin().is_none());
    requests.retire();
    assert!(matches!(requests.finish(first), Completion::Ignore));
}

#[test]
fn remapping_does_not_start_a_second_read_or_reapply_the_first() {
    let requests = Requests::default();
    let first = requests.begin().unwrap();
    requests.retire();
    assert!(requests.begin().is_none());
    assert!(matches!(requests.finish(first), Completion::Retry));
    let latest = requests.begin().unwrap();
    assert!(matches!(requests.finish(latest), Completion::Apply));
}

fn labels() -> super::DetailTargets {
    use gtk4::{Button, Label};
    use std::cell::RefCell;
    use std::rc::Rc;

    super::DetailTargets {
        detail_badge: Label::default(),
        sub_lbl: Label::default(),
        pid_val: Label::default(),
        ppid_val: Label::default(),
        threads_val: Label::default(),
        nice_val: Label::default(),
        state_val: Label::default(),
        rss_val: Label::default(),
        cpus_val: Label::default(),
        cgroup_val: Label::default(),
        prio_btns: Rc::new(RefCell::new(vec![(0, Button::new())])),
        aff_btns: Rc::new(RefCell::new(vec![(String::new(), vec![0], Button::new())])),
        pause_btn: Button::new(),
        resume_btn: Button::new(),
    }
}

fn resources() -> super::ResourceTargets {
    super::ResourceTargets {
        io_fd_badge: gtk4::Label::default(),
        disk_io_val: gtk4::Label::default(),
        char_io_val: gtk4::Label::default(),
        fd_flow: gtk4::FlowBox::new(),
        dev_paths_lbl: gtk4::Label::default(),
        io_fd_note_lbl: gtk4::Label::default(),
        sock_badge: gtk4::Label::default(),
        sock_list_box: gtk4::Box::new(gtk4::Orientation::Vertical, 2),
    }
}

#[test]
fn clear_private_fields_and_never_turn_unavailable_values_into_zero() {
    use gtk4::prelude::*;
    use niridesk_ipc::UiLocale;
    use niridesk_sys::{ProcessFdAccess, ProcessIoAccess, ProcessResourceInspection};

    crate::run_on_adw_test_thread(|| {
        let labels = labels();
        let widgets = resources();
        let mut detail = super::ProcessInspection {
            pid: 42,
            ppid: 1,
            threads: Some(1),
            nice: Some(0),
            state: Some('T'),
            cpus: Some("0".into()),
            cgroup: Some("/private".into()),
            executable: Some("/private".into()),
            rss_kib: Some(0),
            resources: ProcessResourceInspection {
                pid: 42,
                io: ProcessIoAccess::NotFound,
                fds: ProcessFdAccess::NotFound,
            },
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            detail.state = Some('T');
            detail.nice = Some(0);
            detail.rss_kib = Some(0);
            labels.apply(&detail, loc);
            assert_eq!(labels.nice_val.text(), "0");
            assert_ne!(labels.rss_val.text(), "—");
            assert!(labels.prio_btns.borrow()[0].1.has_css_class("active"));
            assert!(labels.aff_btns.borrow()[0].2.has_css_class("active"));
            assert!(labels.pause_btn.has_css_class("active"));
            labels.clear();
            for label in [&labels.sub_lbl, &labels.cgroup_val, &labels.cpus_val] {
                assert_eq!(label.text(), "—");
                assert!(label.tooltip_text().is_none());
            }
            assert!(!labels.prio_btns.borrow()[0].1.has_css_class("active"));
            assert!(!labels.aff_btns.borrow()[0].2.has_css_class("active"));
            assert!(!labels.pause_btn.has_css_class("active"));

            detail.state = None;
            detail.nice = None;
            detail.rss_kib = None;
            labels.apply(&detail, loc);
            assert_eq!(labels.nice_val.text(), "—");
            assert_eq!(labels.rss_val.text(), "—");
            assert!(!labels.prio_btns.borrow()[0].1.has_css_class("active"));
            assert!(!labels.detail_badge.has_css_class("nd-badge-ok"));
            widgets.dev_paths_lbl.set_text("/private");
            widgets.dev_paths_lbl.set_tooltip_text(Some("/private"));
            widgets
                .sock_list_box
                .append(&gtk4::Label::new(Some("private")));
            super::apply_process_resources(&widgets, &detail.resources, loc);
            assert!(widgets.dev_paths_lbl.text().is_empty());
            assert!(widgets.dev_paths_lbl.tooltip_text().is_none());
            let note = widgets
                .sock_list_box
                .first_child()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            assert_ne!(note.text(), "private");
            assert!(note.next_sibling().is_none());
            assert_eq!(widgets.sock_badge.text(), "—");
        }
    });
}

#[test]
fn count_distinct_sockets_only_when_identified_and_mark_partial_scans() {
    use gtk4::prelude::*;
    use niridesk_ipc::UiLocale;
    use niridesk_sys::resource_io::{
        FdCategory, OpenFdBreakdown, OpenFdEntry, ProcNetSocketEntry, ProcessFdAccess,
        ProcessIoAccess, ProcessResourceInspection, SocketProtocol, SocketState,
    };

    crate::run_on_adw_test_thread(|| {
        let widgets = resources();
        let endpoint = ProcNetSocketEntry {
            protocol: SocketProtocol::Tcp,
            local_endpoint: "127.0.0.1:8080".into(),
            remote_endpoint: "0.0.0.0:0".into(),
            state: SocketState::Listen,
            uid: 1000,
            inode: 901,
        };
        let descriptor = |fd, matched| OpenFdEntry {
            fd,
            category: FdCategory::Socket,
            target: String::new(),
            socket_inode: Some(if matched { 901 } else { 902 }),
            socket: if matched {
                Some(endpoint.clone())
            } else {
                None
            },
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let mut data = OpenFdBreakdown::default();
            let update = |input: &OpenFdBreakdown| {
                let res = ProcessResourceInspection {
                    pid: 77,
                    io: ProcessIoAccess::Available(Default::default()),
                    fds: ProcessFdAccess::Available(input.clone()),
                };
                super::apply_process_resources(&widgets, &res, loc);
            };
            let note = || {
                widgets
                    .sock_list_box
                    .first_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap()
                    .text()
            };
            update(&data);
            assert_eq!(widgets.sock_badge.text(), "0");
            assert!(!widgets.sock_badge.has_css_class("nd-badge-warn"));
            data.truncated = true;
            update(&data);
            assert_eq!(widgets.sock_badge.text(), "—");
            assert!(widgets.sock_badge.has_css_class("nd-badge-warn"));
            assert!(widgets.io_fd_note_lbl.is_visible());
            data.truncated = false;
            data.scanned_total = 1;
            data.sockets = 1;
            data.entries.push(descriptor(1, false));
            update(&data);
            assert_eq!(widgets.sock_badge.text(), "—");
            assert!(note().contains('1'));
            assert!(!note().contains("Unix") && !note().contains("本地"));
            data.scanned_total = 3;
            data.sockets = 3;
            data.entries
                .extend([descriptor(2, true), descriptor(3, true)]);
            data.resolved_sockets.push(endpoint.clone());
            update(&data);
            assert_eq!(widgets.sock_badge.text(), "1+");
            assert!(note().contains('1'));
            assert!(
                widgets
                    .sock_list_box
                    .first_child()
                    .unwrap()
                    .next_sibling()
                    .is_some()
            );
            data.entries.remove(0);
            data.scanned_total = 2;
            data.sockets = 2;
            update(&data);
            assert_eq!(widgets.sock_badge.text(), "1");
            assert!(!widgets.sock_badge.has_css_class("nd-badge-warn"));
            assert!(!widgets.io_fd_note_lbl.is_visible());
            widgets.clear();
            assert!(widgets.sock_list_box.first_child().is_none());
            assert_eq!(widgets.sock_badge.text(), "—");
        }
    });
}
