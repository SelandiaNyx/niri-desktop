//! Exercise both sides of interactive authorization with synthetic states.
//! Never construct a bus connection or call the real hostname service.
use super::*;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

fn local(name: &str, saved: bool) -> HostnameState {
    HostnameState {
        current: name.into(),
        saved: saved.then(|| name.to_owned()),
        stamp: None,
        aliases: "proof".into(),
        old_alias: false,
    }
}
fn report(name: &str, saved: bool) -> Report {
    let state = local(name, saved);
    Report {
        saved: state.saved.clone().unwrap_or_default(),
        runtime: name.into(),
        source: if saved { "static" } else { "default" }.into(),
        default: "initial".into(),
        state,
    }
}
fn change(saved: bool) -> HostnameChange {
    HostnameChange {
        before: local("initial", saved),
        desired: Some("updated".into()),
        kernel: "updated".into(),
    }
}
struct Fake {
    reports: RefCell<VecDeque<Report>>,
    authorizations: Cell<u8>,
    auth: Result<(), E>,
    reply: Result<(), E>,
    writes: RefCell<Vec<String>>,
}
impl Fake {
    fn new(list: Vec<Report>) -> Self {
        Self {
            reports: RefCell::new(list.into()),
            authorizations: Cell::default(),
            auth: Ok(()),
            reply: Ok(()),
            writes: RefCell::default(),
        }
    }
}
impl Host for Fake {
    async fn report(&self) -> Result<Report, E> {
        self.reports.borrow_mut().pop_front().ok_or(E::Unavailable)
    }
    async fn authorize(&self) -> Result<(), E> {
        self.authorizations.set(self.authorizations.get() + 1);
        self.auth
    }
    async fn publish(&self, value: &str) -> Result<(), E> {
        self.writes.borrow_mut().push(value.into());
        self.reply
    }
}

#[tokio::test]
async fn static_or_initially_missing_round_trip_restores_exact_source() {
    for saved in [true, false] {
        let fake = Fake::new(vec![
            report("initial", saved),
            report("initial", saved),
            report("updated", true),
            report("updated", true),
            report("updated", true),
            report("initial", saved),
        ]);
        let inverse = change(saved).run(&fake).await.unwrap();
        assert_eq!(inverse.resulting_name(), "initial");
        assert_eq!(inverse.desired(), saved.then_some("initial"));
        let restored = inverse.run(&fake).await.unwrap();
        assert!(restored.before == local("initial", saved));
        assert_eq!(fake.authorizations.get(), 2);
        assert_eq!(
            *fake.writes.borrow(),
            ["updated", if saved { "initial" } else { "" }]
        );
    }
}

#[tokio::test]
async fn cancellation_untrusted_sources_and_identity_drift_do_not_publish() {
    for error in [E::Cancelled, E::Unauthorized, E::TimedOut] {
        let mut fake = Fake::new(vec![report("initial", true)]);
        fake.auth = Err(error);
        assert!(matches!(change(true).run(&fake).await,Err(e) if e==error));
        assert!(fake.writes.borrow().is_empty());
    }
    let mut transient = report("initial", false);
    transient.source = "transient".into();
    let fake = Fake::new(vec![transient]);
    assert!(matches!(change(false).run(&fake).await, Err(E::Transient)));
    assert_eq!(fake.authorizations.get(), 0);
    let mut different_alias = report("initial", true);
    different_alias.state.aliases = "edited".into();
    for changed in [different_alias, report("someone-else", true)] {
        let fake = Fake::new(vec![report("initial", true), changed]);
        assert!(matches!(change(true).run(&fake).await, Err(E::Changed)));
        assert_eq!(fake.authorizations.get(), 1);
        assert!(fake.writes.borrow().is_empty());
    }
}

#[tokio::test]
async fn changed_default_cannot_clear_the_static_file_on_undo() {
    let fake = Fake::new(vec![
        report("initial", false),
        report("initial", false),
        report("updated", true),
    ]);
    let inverse = change(false).run(&fake).await.unwrap();
    let mut update = report("updated", true);
    update.default = "different".into();
    let fake = Fake::new(vec![report("updated", true), update]);
    assert!(matches!(inverse.run(&fake).await, Err(E::Changed)));
    assert!(fake.writes.borrow().is_empty());
}

#[tokio::test]
async fn missing_receipt_and_partial_success_remain_unconfirmed() {
    for case in [
        "kernel",
        "file",
        "timeout",
        "response",
        "stale",
        "unavailable",
    ] {
        let mut after = report("updated", true);
        match case {
            "kernel" => after.runtime = "initial".into(),
            "file" => after.saved = "initial".into(),
            "stale" => after = report("initial", true),
            _ => {}
        }
        let mut records = vec![report("initial", true), report("initial", true)];
        if case != "unavailable" {
            records.push(after);
        }
        let mut fake = Fake::new(records);
        if matches!(case, "timeout" | "response") {
            fake.reply = Err(E::Unconfirmed);
        }
        assert!(
            matches!(change(true).run(&fake).await, Err(E::Unconfirmed)),
            "{case}"
        );
        assert_eq!(*fake.writes.borrow(), ["updated"]);
    }
}
