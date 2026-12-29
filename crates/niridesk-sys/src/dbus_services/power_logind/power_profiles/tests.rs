//! Private-bus fixtures emulate both the power service and competing holds.
//! The ignored integration case requires an explicitly isolated session bus.
//! Tests never connect to a system daemon or use the host power controls.

use super::*;
use std::sync::{Arc, Mutex};
use zbus::Str;

fn row(values: &[(&str, &'static str)]) -> Row {
    values
        .iter()
        .map(|&(key, value)| (key.to_owned(), OwnedVariant::from(Str::from(value))))
        .collect()
}

fn profile(value: &'static str) -> Row {
    row(&[("Profile", value)])
}

#[test]
fn only_known_unique_profiles_are_eligible() {
    for invalid in [
        "",
        "turbo",
        "gaming",
        "balanced ",
        "BALANCED",
        "power_saver",
    ] {
        assert!(parse(invalid).is_err());
    }
    for bad in [
        vec![],
        vec![Row::new()],
        vec![profile("balanced"), profile("balanced")],
        vec![profile("performance"), profile("future")],
    ] {
        assert!(names(bad).is_err());
    }
    assert_eq!(
        names(vec![profile("balanced")]).unwrap(),
        [PowerProfile::Balanced]
    );
}

#[derive(Default)]
struct State {
    active: String,
    fail_set: bool,
    concurrent_edit: Option<std::path::PathBuf>,
    allow_performance: bool,
    held: bool,
    foreign: bool,
    foreign_after_reads: Option<u8>,
    writes: usize,
    releases: usize,
    holds: usize,
}

struct Fixture(Arc<Mutex<State>>);

#[zbus::interface(name = "org.freedesktop.UPower.PowerProfiles")]
impl Fixture {
    #[zbus(property)]
    fn active_profile(&self) -> String {
        self.0.lock().unwrap().active.clone()
    }

    #[zbus(property)]
    fn set_active_profile(&mut self, value: String) {
        let mut state = self.0.lock().unwrap();
        state.writes += 1;
        if let Some(file) = state.concurrent_edit.take() {
            std::fs::write(file, r#"{"custom":"edited concurrently"}"#).unwrap();
        }
        if !state.fail_set {
            state.active = value;
        }
    }

    #[zbus(property)]
    fn profiles(&self) -> Vec<Row> {
        let mut profiles = vec![profile("power-saver"), profile("balanced")];
        if self.0.lock().unwrap().allow_performance {
            profiles.push(profile("performance"));
        }
        profiles
    }

    #[zbus(property)]
    fn performance_degraded(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn active_profile_holds(&self) -> Vec<Row> {
        let mut state = self.0.lock().unwrap();
        if let Some(remaining) = state.foreign_after_reads {
            if remaining == 0 {
                state.foreign = true;
                state.foreign_after_reads = None;
            } else {
                state.foreign_after_reads = Some(remaining - 1);
            }
        }
        let mut holds = vec![];
        if state.foreign {
            holds.push(row(&[
                ("Profile", "power-saver"),
                ("ApplicationId", "other"),
                ("Reason", "other"),
            ]));
        }
        if state.held {
            holds.push(row(&[
                ("Profile", "performance"),
                ("ApplicationId", APP),
                ("Reason", REASON),
            ]));
        }
        holds
    }

    fn hold_profile(&self, name: &str, reason: &str, app: &str) -> u32 {
        assert_eq!((name, reason, app), ("performance", REASON, APP));
        let mut state = self.0.lock().unwrap();
        state.holds += 1;
        state.held = true;
        state.active = "performance".to_owned();
        3701
    }

    fn release_profile(&self, cookie: u32) {
        assert_eq!(cookie, 3701);
        let mut state = self.0.lock().unwrap();
        state.releases += 1;
        state.held = false;
        state.active = "balanced".to_owned();
    }
}

struct Bus {
    client: PowerProfilesClient,
    service: Connection,
    state: Arc<Mutex<State>>,
}

impl Bus {
    async fn new() -> Self {
        assert_eq!(
            std::env::var("NIRIDESK_PRIVATE_PPD_TEST").as_deref(),
            Ok("1")
        );
        let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        // A test daemon must never claim a desktop name. Only the socket
        // pinned by tools/check-private-bus.sh is accepted, even with an
        // explicit test flag and an inherited live session address.
        let root = std::env::var("XDG_RUNTIME_DIR").unwrap();
        let expected = format!("unix:path={root}/power-fixture/bus");
        assert_eq!(addr.split(',').next(), Some(expected.as_str()));
        assert!(!addr.contains(';'));
        let client = PowerProfilesClient {
            conn: Connection::session().await.unwrap(),
            private_uid: Some(niridesk_fs::effective_uid()),
        };
        assert!(client.observation().await.is_err());
        let state = Arc::new(Mutex::new(State {
            active: "balanced".into(),
            allow_performance: true,
            ..State::default()
        }));
        let service = zbus::connection::Builder::address(addr.as_str())
            .serve_at(PRIMARY.path, Fixture(state.clone()))
            .serve_at(LEGACY.path, Legacy(state.clone()))
            .build()
            .await
            .unwrap();
        service.request_name(PRIMARY.name).await.unwrap();
        Self {
            client,
            service,
            state,
        }
    }

    async fn manual(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.active = "power-saver".into();
            state.held = false;
        }
        self.service
            .emit_signal(
                None::<()>,
                PRIMARY.path,
                PRIMARY.name,
                "ProfileReleased",
                &3701u32,
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires tools/check-private-bus.sh"]
async fn private_ppd_access_requires_unique_owner_readback_and_cookie() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let bus = Bus::new().await;
        let client = &bus.client;
        let state = &bus.state;
        let mut wrong = client.clone();
        wrong.private_uid = Some(client.uid() ^ 1);
        assert!(wrong.active_profile().await.is_err());
        let another = Connection::session().await.unwrap();
        another.request_name(LEGACY.name).await.unwrap();
        assert!(client.active_profile().await.is_err());
        another.release_name(LEGACY.name).await.unwrap();
        assert_eq!(client.active_profile().await.unwrap(), "balanced");
        state.lock().unwrap().allow_performance = false;
        assert!(client.set_active_profile("performance").await.is_err());
        state.lock().unwrap().allow_performance = true;
        state.lock().unwrap().foreign = true;
        assert!(client.set_active_profile("performance").await.is_err());
        assert!(
            client
                .hold(&client.observation().await.unwrap())
                .await
                .is_err()
        );
        state.lock().unwrap().foreign = false;
        assert_eq!(state.lock().unwrap().writes, 0);
        state.lock().unwrap().fail_set = true;
        assert!(client.set_active_profile("performance").await.is_err());
        state.lock().unwrap().fail_set = false;
        let stale = client.observation().await.unwrap();
        client.set_active_profile("power-saver").await.unwrap();
        assert!(
            client
                .switch(&stale, PowerProfile::Performance)
                .await
                .is_err()
        );
        client.set_active_profile("balanced").await.unwrap();
        let before = client.observation().await.unwrap();
        let hold = client.hold(&before).await.unwrap();
        assert!(hold.verified(&client.observation().await.unwrap()));
        hold.release().await;
        assert_eq!(client.active_profile().await.unwrap(), "balanced");
        let mut hold = client.hold(&before).await.unwrap();
        bus.manual().await;
        hold.lost().await;
        hold.release().await;
        assert_eq!(client.active_profile().await.unwrap(), "power-saver");
        assert_eq!(state.lock().unwrap().releases, 1);
        assert_eq!(state.lock().unwrap().writes, 3);
        let mut hold = client
            .hold(&client.observation().await.unwrap())
            .await
            .unwrap();
        bus.service.release_name(PRIMARY.name).await.unwrap();
        hold.lost().await;
        hold.release().await;
        assert_eq!(state.lock().unwrap().releases, 1);
        assert_eq!(state.lock().unwrap().holds, 3);
    })
    .await
    .unwrap();
}

use crate::{
    dbus_services::PerfOrchestrator,
    fs_safe::sockets::SocketWorkspace,
    niri::{NiriWindow, NiriWindowLayout},
};
use niridesk_ipc::{PerfMode, PerformanceAction};

fn game() -> NiriWindow {
    NiriWindow {
        id: 1,
        app_id: Some("cs2".into()),
        title: None,
        pid: None,
        workspace_id: None,
        is_focused: true,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

#[tokio::test]
#[ignore = "requires tools/check-private-bus.sh"]
async fn private_ppd_policy_conflict_rollback_and_exact_undo() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let bus = Bus::new().await;
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.join("state/niridesk");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("performance.json");
        let raw = r#"{"mode":"balanced", "custom" : [23.10, false]}"#;
        std::fs::write(&file, raw).unwrap();
        let mut worker = PerfOrchestrator::fixture(root, Some(bus.client.clone()));
        let first = worker.inspect().await.unwrap();
        assert_eq!(worker.inspect().await.unwrap(), first);
        let change = PerformanceAction::SetMode {
            revision: first.revision,
            mode: PerfMode::Eco,
        };
        bus.state.lock().unwrap().foreign = true;
        assert!(worker.request(change, None).await.is_err());
        assert_eq!(bus.state.lock().unwrap().writes, 0);
        bus.state.lock().unwrap().foreign = false;
        let review = worker.inspect().await.unwrap();
        let edit = PerformanceAction::SetMode {
            revision: review.revision,
            mode: PerfMode::Eco,
        };
        let eco = worker.request(edit, Some(true)).await.unwrap();
        assert!(worker.request(edit, None).await.is_err());
        assert!(eco.saved.auto_enabled);
        assert_eq!(eco.power.unwrap().active, PowerProfile::Saver);
        assert_eq!(
            eco.undo.unwrap().restore_power,
            Some(PowerProfile::Balanced)
        );
        assert_eq!(eco.undo.unwrap().saved, first.saved);
        let undone = worker
            .request(
                PerformanceAction::Undo {
                    revision: eco.revision,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(undone.power.unwrap().active, PowerProfile::Balanced);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
        bus.state.lock().unwrap().concurrent_edit = Some(file.clone());
        let conflict = PerformanceAction::SetMode {
            revision: undone.revision,
            mode: PerfMode::Performance,
        };
        assert!(worker.request(conflict, None).await.is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"custom":"edited concurrently"}"#
        );
        assert_eq!(bus.state.lock().unwrap().active, "balanced");
        assert_eq!(bus.state.lock().unwrap().writes, 4);
        let review = worker.inspect().await.unwrap();
        let action = PerformanceAction::SetMode {
            revision: review.revision,
            mode: PerfMode::Gaming,
        };
        let game = worker.request(action, None).await.unwrap();
        assert!(worker.outcome().gaming_dnd);
        bus.manual().await;
        assert!(
            worker
                .request(
                    PerformanceAction::Undo {
                        revision: game.revision
                    },
                    None
                )
                .await
                .is_err()
        );
        let newer = worker.inspect().await.unwrap();
        assert_eq!(newer.undo.unwrap().restore_power, None);
        let settings = worker
            .request(
                PerformanceAction::Undo {
                    revision: newer.revision,
                },
                None,
            )
            .await
            .unwrap();
        assert!(!worker.outcome().gaming_dnd);
        assert_eq!(settings.saved.mode, PerfMode::Balanced);
        assert_eq!(bus.state.lock().unwrap().active, "power-saver");
        // Explicit reapplication and runtime-only undo must not consume a
        // file receipt from an unrelated edit.
        let reapplied = worker
            .request(
                PerformanceAction::SetMode {
                    revision: settings.revision,
                    mode: PerfMode::Balanced,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            reapplied.undo.unwrap().restore_power,
            Some(PowerProfile::Saver)
        );
        worker
            .request(
                PerformanceAction::Undo {
                    revision: reapplied.revision,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(bus.state.lock().unwrap().active, "power-saver");
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires tools/check-private-bus.sh"]
async fn private_ppd_manual_override_and_late_foreign_hold_take_priority() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let bus = Bus::new().await;
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.join("state/niridesk");
        let file = root.join("performance.json");
        let mut worker = PerfOrchestrator::fixture(root, Some(bus.client.clone()));
        worker.focus(Some(&game())).await;
        assert!(!file.exists());
        assert_eq!(bus.state.lock().unwrap().holds, 0);
        let first = worker.inspect().await.unwrap();
        let policy = worker
            .request(
                PerformanceAction::SetAuto {
                    revision: first.revision,
                    enabled: true,
                },
                None,
            )
            .await
            .unwrap();
        assert!(policy.saved.auto_enabled);
        let bytes = std::fs::read(&file).unwrap();
        worker.focus(None).await;
        worker.focus(Some(&game())).await;
        assert!(worker.outcome().gaming_dnd);
        assert_eq!(
            worker.inspect().await.unwrap().saved.mode,
            PerfMode::Balanced
        );
        assert!(worker.outcome().temporary_game);
        worker.focus(None).await;
        assert_eq!(bus.state.lock().unwrap().releases, 1);
        assert!(!worker.outcome().gaming_dnd);
        worker.focus(Some(&game())).await;
        bus.manual().await;
        let lost = worker.notice().await;
        worker.service_changed(lost).await;
        assert!(!worker.outcome().temporary_game);
        worker.focus(Some(&game())).await;
        assert_eq!(bus.state.lock().unwrap().holds, 2);
        worker.focus(None).await;
        worker.focus(Some(&game())).await;
        assert_eq!(bus.state.lock().unwrap().holds, 2);
        assert_eq!(bus.state.lock().unwrap().active, "power-saver");
        worker.focus(None).await;
        bus.state.lock().unwrap().active = "balanced".into();
        worker.focus(Some(&game())).await;
        bus.state.lock().unwrap().foreign = true;
        let invalidated = vec!["ActiveProfileHolds"];
        bus.service
            .emit_signal(
                None::<()>,
                PRIMARY.path,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(PRIMARY.name, Row::new(), invalidated),
            )
            .await
            .unwrap();
        let lost = worker.notice().await;
        assert!(!lost);
        worker.service_changed(lost).await;
        assert!(!worker.outcome().temporary_game);
        assert_eq!(bus.state.lock().unwrap().writes, 0);
        assert_eq!(bus.state.lock().unwrap().releases, 1);
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    })
    .await
    .unwrap();
}

/// A two-profile compatibility daemon without performance telemetry or
/// hold methods can still support a verified ordinary manual switch.
struct Legacy(Arc<Mutex<State>>);

#[zbus::interface(name = "net.hadess.PowerProfiles")]
impl Legacy {
    #[zbus(property)]
    fn active_profile(&self) -> String {
        self.0.lock().unwrap().active.clone()
    }
    #[zbus(property)]
    fn set_active_profile(&mut self, value: String) {
        let mut state = self.0.lock().unwrap();
        state.active = value;
        state.writes += 1;
    }
    #[zbus(property)]
    fn profiles(&self) -> Vec<Row> {
        vec![profile("power-saver"), profile("balanced")]
    }
    #[zbus(property)]
    fn active_profile_holds(&self) -> Vec<Row> {
        vec![]
    }
}

#[tokio::test]
#[ignore = "requires tools/check-private-bus.sh"]
async fn private_ppd_legacy_endpoint_and_last_moment_competing_hold() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let bus = Bus::new().await;
        let before = bus.client.observation().await.unwrap();
        // The two consistency reads still agree. A new hold appears on
        // the final property read immediately preceding the manual Set.
        bus.state.lock().unwrap().foreign_after_reads = Some(2);
        assert!(
            bus.client
                .switch(&before, PowerProfile::Saver)
                .await
                .is_err()
        );
        assert_eq!(bus.state.lock().unwrap().writes, 0);
        bus.state.lock().unwrap().foreign = false;
        bus.service.request_name(LEGACY.name).await.unwrap();
        assert_eq!(bus.client.observation().await.unwrap().endpoint, PRIMARY);
        bus.service.release_name(PRIMARY.name).await.unwrap();
        let legacy = bus.client.observation().await.unwrap();
        assert_eq!(legacy.endpoint, LEGACY);
        assert_eq!(legacy.status.degraded, None);
        assert!(!legacy.status.performance);
        assert!(bus.client.hold(&legacy).await.is_err());
        assert!(
            bus.client
                .switch(&before, PowerProfile::Saver)
                .await
                .is_err()
        );
        let changed = bus
            .client
            .switch(&legacy, PowerProfile::Saver)
            .await
            .unwrap();
        assert_eq!(changed.status.active, PowerProfile::Saver);
        assert_eq!(bus.state.lock().unwrap().writes, 1);
    })
    .await
    .unwrap();
}
