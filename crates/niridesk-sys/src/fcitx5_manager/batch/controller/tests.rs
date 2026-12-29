//! Simulated Controller1 with deterministic ownership changes. Tests never
//! connect to a real bus, start Fcitx5 or call an external program.

use super::*;
use std::cell::{Cell, RefCell};
use std::future::ready;

struct Bus {
    reads: Cell<usize>,
    replace_after: usize,
    current_ui: bool,
    calls: RefCell<Vec<Slot>>,
}
impl Bus {
    fn stable() -> Self {
        Self {
            reads: Cell::new(0),
            replace_after: usize::MAX,
            current_ui: true,
            calls: RefCell::default(),
        }
    }
}

impl Controller for Bus {
    async fn owner(&self) -> Option<Owner> {
        let n = self.reads.get() + 1;
        self.reads.set(n);
        Some(Owner {
            unique: if n > self.replace_after {
                ":1.3".into()
            } else {
                ":1.2".into()
            },
            pid: 12,
            uid: 30,
        })
    }
    async fn classic(&self, _: &Owner) -> Option<bool> {
        Some(self.current_ui)
    }
    async fn reload(&self, owner: &Owner, slot: Slot) -> Option<()> {
        assert_eq!(owner.unique, ":1.2");
        self.calls.borrow_mut().push(slot);
        Some(())
    }
}

#[test]
fn missing_abstract_and_non_socket_addresses_are_rejected_before_connection() {
    let stage = crate::system_ops::create_unique_stage_dir("fcitx-address").unwrap();
    let path = stage.0.join("no-session");
    let address: Address = format!("unix:path={}", path.display()).parse().unwrap();
    assert!(!local(&address, fs_safe::effective_uid()));
    fs::write(&path, "").unwrap();
    assert!(!local(&address, fs_safe::effective_uid()));
    assert!(!local(
        &"unix:abstract=not-local-file".parse().unwrap(),
        fs_safe::effective_uid()
    ));
}

#[tokio::test]
async fn a_new_owner_before_or_after_reload_aborts_and_never_addresses_the_replacement() {
    for changes_after in [1, 2] {
        let bus = Bus {
            replace_after: changes_after,
            ..Bus::stable()
        };
        let sent = deliver(&bus, 12, 30, &[Slot::ClassicUi, Slot::Core], || ready(true)).await;
        assert!(sent.is_none());
        assert_eq!(bus.calls.borrow().len(), changes_after - 1);
    }
    let bus = Bus::stable();
    assert!(
        deliver(&bus, 11, 30, &[Slot::Core], || ready(true))
            .await
            .is_none()
    );
    assert!(
        deliver(&bus, 12, 31, &[Slot::Core], || ready(true))
            .await
            .is_none()
    );
    assert!(bus.calls.borrow().is_empty());
}

#[tokio::test]
async fn inactive_classicui_foreign_documents_and_changed_providers_never_get_a_reload() {
    let bus = Bus {
        current_ui: false,
        ..Bus::stable()
    };
    assert!(
        deliver(&bus, 12, 30, &[Slot::ClassicUi], || ready(true))
            .await
            .is_none()
    );
    assert!(
        deliver(&bus, 12, 30, &[Slot::Profile], || ready(true))
            .await
            .is_none()
    );
    assert!(
        deliver(&bus, 12, 30, &[Slot::Electron], || ready(true))
            .await
            .is_none()
    );
    assert!(bus.calls.borrow().is_empty());

    let stage = crate::system_ops::create_unique_stage_dir("fcitx-watch").unwrap();
    let dir = stage.0.join("fcitx5/conf");
    fs::create_dir_all(&dir).unwrap();
    let provider = dir.join("cloudpinyin.conf");
    fs::write(&provider, "Backend=Google\n").unwrap();
    let watch = Watch::capture(&stage.0, [Slot::Pinyin, Slot::CloudPinyin]).unwrap();
    fs::write(&provider, "Backend=Baidu\n").unwrap();
    assert!(
        deliver(&bus, 12, 30, &[Slot::Pinyin], || ready(watch.current()))
            .await
            .is_none()
    );
    assert!(bus.calls.borrow().is_empty());
}

#[tokio::test]
async fn a_single_owner_can_only_receive_the_selected_reload_in_verified_order() {
    let bus = Bus::stable();
    let slots = [Slot::CloudPinyin, Slot::Pinyin];
    assert!(
        deliver(&bus, 12, 30, &slots, || ready(true))
            .await
            .is_some()
    );
    assert_eq!(bus.calls.borrow().as_slice(), slots);
    let count = Cell::new(0);
    assert!(
        deliver(&bus, 12, 30, &slots, || {
            count.set(count.get() + 1);
            ready(count.get() == 1)
        })
        .await
        .is_none()
    );
    assert_eq!(bus.calls.borrow().len(), 3);
}
