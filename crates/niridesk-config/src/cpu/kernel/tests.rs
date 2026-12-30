//! Synthetic sysfs and manager only. Model shared policies, sparse CPUs,
//! direct file replacement, a sleep transition and a partial hotplug.
//! Never query the machine's CPU drivers, power manager or Polkit.

use super::*;
use crate::{
    cpu::{Block, Request, protocol::options},
    proof::{self, Operation},
};
use niridesk_fs::sockets::SocketWorkspace;
use std::{
    fs::{self, File},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

struct Rig(SocketWorkspace);
const PREF: &str = "energy_performance_preference";
const PREFS: &str = "energy_performance_available_preferences";

fn allow() -> Gate {
    Ok("a".repeat(64))
}

fn attr(dir: &Path, name: &str, value: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("{value}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
}
fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap()
}

impl Rig {
    fn new() -> Self {
        let rig = Self(SocketWorkspace::new().unwrap());
        attr(&rig.0.join("power/suspend_stats"), "success", "1");
        attr(&rig.cpu(), "present", "2-3,7-8");
        attr(&rig.cpu(), "online", "2-3,7");
        for (id, online, members) in [(2, "2 3", "2 3"), (8, "7", "7 8")] {
            let policy = rig.policy(id);
            attr(&policy, "affected_cpus", online);
            attr(&policy, "related_cpus", members);
            attr(&policy, "scaling_driver", "acpi-cpufreq");
            attr(&policy, "scaling_governor", "schedutil");
            attr(
                &policy,
                "scaling_available_governors",
                "powersave performance schedutil userspace ",
            );
            attr(&policy, "scaling_cur_freq", "1200000");
        }
        rig
    }
    fn online(&self) {
        attr(&self.cpu(), "online", "2-3,7-8");
        attr(&self.policy(8), "affected_cpus", "7 8");
    }
    fn preference(&self, id: u32, driver: &str) {
        let policy = self.policy(id);
        attr(&policy, "scaling_driver", driver);
        attr(&policy, "scaling_governor", "powersave");
        attr(&policy, PREF, "power");
        attr(
            &policy,
            PREFS,
            "default performance balance_performance balance_power power dynamic",
        );
    }
    fn cpu(&self) -> PathBuf {
        self.0.join("devices/system/cpu")
    }
    fn policy(&self, id: u32) -> PathBuf {
        self.cpu().join(format!("cpufreq/policy{id}"))
    }
    fn sys(&self) -> Sysfs {
        Sysfs {
            sys: File::open(self.0.path()).unwrap(),
            uid: niridesk_fs::effective_uid(),
            gid: rustix::process::getegid().as_raw(),
            writable: true,
        }
    }
    fn inventory(&self) -> Inventory {
        State::read(&self.sys()).unwrap().inventory(&allow())
    }
    fn get(&self, key: Key) -> Result<Reading, Block> {
        self.inventory()
            .controls()
            .find(|f| f.key == key)
            .unwrap()
            .action
            .clone()
    }
}

#[test]
fn compact_lists_are_bounded_canonical_and_distinct_from_policy_members() {
    assert_eq!(
        scan::processors("0,2-4,19", true).unwrap(),
        [0, 2, 3, 4, 19]
    );
    assert_eq!(
        scan::processors("0 2 3 4 19", false).unwrap(),
        [0, 2, 3, 4, 19]
    );
    for bad in [
        "0-2147483647",
        "0-8192",
        "0-2,2",
        "2,1",
        "-1",
        "2-0",
        "0,",
        "00",
        "01",
        "0 2",
        "",
    ] {
        assert!(scan::processors(bad, true).is_none(), "{bad}")
    }
    for bad in ["0-2", "0,2", "0  2", "1 1", "5 3", "3\n1"] {
        assert!(scan::processors(bad, false).is_none())
    }
    assert_eq!(scan::processors("", false).unwrap(), Vec::<u32>::new());
}

#[test]
fn only_canonical_typed_scopes_and_advertised_reversible_values_are_accepted() {
    let rig = Rig::new();
    let now = rig.get(Key::Governor(8)).unwrap();
    attr(
        &rig.policy(8),
        "scaling_available_governors",
        "schedutil custom userspace powersave",
    );
    assert!(
        rig.get(Key::Governor(8))
            .unwrap()
            .change("custom")
            .is_none()
    );
    for bad in [
        "userspace",
        "schedutil",
        "forged",
        "powersave\n",
        "power",
        "../powersave",
        "power;true",
    ] {
        assert!(now.change(bad).is_none(), "{bad}")
    }
    for bad in [
        "",
        "powersave\tperformance",
        "a\nb",
        "power power",
        " power",
        "power/",
        "power\u{202e}",
    ] {
        assert!(options(bad).is_none(), "{bad}")
    }
    for key in [
        Key::Governor(8),
        Key::Preference(9),
        Key::Boost(2),
        Key::GlobalBoost,
        Key::NoTurbo,
    ] {
        let req = Request {
            key,
            operation: Operation::Save,
            base: now.version(),
            desired: now.change("powersave").unwrap().version(),
            nonce: proof::new_nonce().unwrap(),
        };
        let args = req.arguments();
        assert_eq!(Request::parse(&args), Some(req.clone()));
        for (i, bad) in [
            (0, "profile-v1"),
            (1, "set"),
            (2, "cpu.boost.08"),
            (2, "cpu.governor.-1"),
            (2, "cpu.preference.7/path"),
            (2, "cpu.gov.7"),
            (2, "cpu.boost"),
            (3, "invalid"),
            (4, ""),
            (5, "-"),
        ] {
            let mut copy = args.clone();
            copy[i] = bad.into();
            assert!(Request::parse(&copy).is_none())
        }
        let mut copy = args.to_vec();
        copy.push("extra".into());
        assert!(Request::parse(&copy).is_none());
        assert!(Request::parse(&args[..5]).is_none())
    }
}

#[test]
fn shared_policy_exact_members_and_write_leave_every_other_setting_intact() {
    let rig = Rig::new();
    let inventory = rig.inventory();
    assert!(!inventory.partial);
    assert_eq!(inventory.policies.len(), 2);
    assert_eq!(inventory.policies[0].online, [2, 3]);
    assert_eq!(inventory.policies[1].online, [7]);
    assert_eq!(inventory.policies[1].related, [7, 8]);
    let key = Key::Governor(2);
    let old = rig.get(key).unwrap();
    let next = old.change("powersave").unwrap();
    let sibling = rig.get(Key::Governor(8)).unwrap();
    attr(&rig.policy(2), "scaling_cur_freq", "3400000");
    change_in(&rig.sys(), &old, &next, allow).unwrap();
    assert_eq!(rig.get(key), Ok(next.clone()));
    assert_eq!(rig.get(Key::Governor(8)), Ok(sibling));
    assert_eq!(read(&rig.policy(8), "scaling_governor"), "schedutil\n");
    change_in(&rig.sys(), &next, &old, allow).unwrap();
    assert_eq!(rig.get(key), Ok(old));
}

#[test]
fn switching_a_governor_never_changes_hidden_hardware_preferences() {
    for driver in ["intel_pstate", "amd-pstate-epp", "future-driver"] {
        let rig = Rig::new();
        rig.preference(2, driver);
        let p = rig.policy(2);
        let key = Key::Preference(2);
        assert_eq!(rig.get(Key::Governor(2)), Err(Block::CoupledPreference));
        let current = rig.get(key).unwrap();
        assert!(current.change("dynamic").is_none());
        assert!(current.change("default").is_none());
        let next = current.change("balance_power").unwrap();
        change_in(&rig.sys(), &current, &next, allow).unwrap();
        assert_eq!(rig.get(key), Ok(next));
        assert_eq!(read(&p, "scaling_governor"), "powersave\n");
        attr(&p, "scaling_governor", "performance");
        assert_eq!(rig.get(key), Err(Block::PerformanceLock));
        assert_eq!(rig.get(Key::Governor(2)), Err(Block::CoupledPreference));
        attr(&p, "scaling_governor", "powersave");
        for (value, reason) in [
            ("dynamic(profile:balance_power)", Block::DynamicPreference),
            ("dynamic", Block::DynamicPreference),
            ("120", Block::NoRestore),
            ("default", Block::NoRestore),
            ("custom", Block::NoRestore),
        ] {
            attr(&p, PREF, value);
            assert_eq!(rig.get(key), Err(reason));
        }
        if driver != "future-driver" {
            fs::remove_file(p.join(PREF)).unwrap();
            fs::remove_file(p.join(PREFS)).unwrap();
            assert_eq!(rig.get(Key::Governor(2)), Err(Block::CoupledPreference));
        }
    }
}

#[test]
fn fully_offline_policies_remain_visible_without_enabling_global_boost() {
    let rig = Rig::new();
    attr(&rig.cpu(), "online", "2-3");
    attr(&rig.policy(8), "affected_cpus", "");
    attr(&rig.cpu().join("cpufreq"), "boost", "1");
    let view = rig.inventory();
    assert!(!view.partial);
    assert_eq!(view.online, [2, 3]);
    assert_eq!(view.present, [2, 3, 7, 8]);
    assert_eq!(view.offline_policies, [(8, vec![7, 8])]);
    assert_eq!(view.policies.len(), 1);
    assert_eq!(rig.get(Key::GlobalBoost), Err(Block::Unverified));
    assert!(rig.get(Key::Governor(2)).is_ok());
}

#[test]
fn only_a_distinct_local_boost_can_change_when_a_master_switch_is_present() {
    let rig = Rig::new();
    rig.online();
    let freq = rig.cpu().join("cpufreq");
    attr(&freq, "boost", "1");
    let global = rig.get(Key::GlobalBoost).unwrap();
    assert_eq!(global.key().enabled("1"), Some(true));
    attr(&rig.policy(8), "boost", "0");
    attr(&rig.policy(2), "boost", "1");
    assert_eq!(rig.get(Key::GlobalBoost), Err(Block::ConflictingBoost));
    let old = rig.get(Key::Boost(8)).unwrap();
    let next = old.change("1").unwrap();
    change_in(&rig.sys(), &old, &next, allow).unwrap();
    assert_eq!(rig.get(Key::Boost(8)), Ok(next));
    assert_eq!(read(&freq, "boost"), "1\n");
    assert_eq!(read(&rig.policy(2), "boost"), "1\n");
    attr(&freq, "boost", "0");
    assert_eq!(rig.get(Key::Boost(8)), Err(Block::BoostGate));
}

#[test]
fn no_turbo_polarity_floor_and_whole_machine_scope_are_explicit() {
    let rig = Rig::new();
    for id in [2, 8] {
        rig.preference(id, "intel_pstate")
    }
    let ctrl = rig.cpu().join("intel_pstate");
    attr(&ctrl, "no_turbo", "0");
    attr(&ctrl, "turbo_pct", "40");
    attr(&ctrl, "min_perf_pct", "20");
    assert_eq!(rig.get(Key::NoTurbo), Err(Block::Unverified));
    rig.online();
    let current = rig.get(Key::NoTurbo).unwrap();
    assert_eq!(current.key().enabled("0"), Some(true));
    let next = current.change("1").unwrap();
    assert_eq!(next.key().enabled("1"), Some(false));
    change_in(&rig.sys(), &current, &next, allow).unwrap();
    assert_eq!(rig.get(Key::NoTurbo), Ok(next));
    assert_eq!(read(&ctrl, "min_perf_pct"), "20\n");
    attr(&ctrl, "min_perf_pct", "65");
    assert_eq!(rig.get(Key::NoTurbo), Err(Block::MinimumLimit));
    fs::remove_file(ctrl.join("min_perf_pct")).unwrap();
    assert!(rig.get(Key::NoTurbo).is_ok());
    for pct in ["0", "100", "-1", "bogus"] {
        attr(&ctrl, "turbo_pct", pct);
        assert_eq!(rig.get(Key::NoTurbo), Err(Block::Unverified));
    }
    fs::remove_file(ctrl.join("turbo_pct")).unwrap();
    assert_eq!(rig.get(Key::NoTurbo), Err(Block::Unverified));
    attr(&rig.cpu().join("cpufreq"), "boost", "1");
    for key in [Key::NoTurbo, Key::GlobalBoost] {
        assert_eq!(rig.get(key), Err(Block::ConflictingBoost))
    }
}

#[test]
fn manager_takeover_sleep_rebind_and_hotplug_veto_a_pinned_write() {
    for event in 0..7 {
        let rig = Rig::new();
        let old = rig.get(Key::Governor(2)).unwrap();
        let next = old.change("powersave").unwrap();
        let path = rig.policy(2);
        let check = || {
            match event {
                0 => return Err(Issue::Ppd),
                1 => return Ok("b".repeat(64)),
                2 => attr(&rig.0.join("power/suspend_stats"), "success", "2"),
                3 => rig.online(),
                4 => attr(&path, "related_cpus", "2 3 7"),
                5 => attr(&path, "scaling_available_governors", "powersave schedutil"),
                _ => {
                    fs::rename(path.join("scaling_governor"), path.join("previous")).unwrap();
                    attr(&path, "scaling_governor", "schedutil");
                }
            }
            allow()
        };
        assert!(change_in(&rig.sys(), &old, &next, check).is_err());
        assert_eq!(read(&path, "scaling_governor"), "schedutil\n");
        if event == 6 {
            assert_eq!(read(&path, "previous"), "schedutil\n")
        }
    }
}

#[test]
fn malformed_members_aliases_and_read_only_mounts_never_gain_authority() {
    let rig = Rig::new();
    let path = rig.policy(2);
    let mut sys = rig.sys();
    sys.writable = false;
    let (state, gate) = capture(&sys, || panic!("no owner query on a read-only mount")).unwrap();
    assert!(
        state
            .inventory(&gate)
            .controls()
            .all(|f| f.action == Err(Block::ReadOnly))
    );
    for issue in [
        Issue::Ppd,
        Issue::Manager("tuned.service"),
        Issue::Unavailable,
    ] {
        assert!(
            state_after_gate(&rig, Err(issue))
                .controls()
                .all(|f| f.action == Err(Block::Policy(issue)))
        );
    }
    for malformed in ["2 2", "2", "2 3 7", "2\u{202e}3"] {
        attr(&path, "affected_cpus", malformed);
        assert!(rig.inventory().partial);
        assert!(rig.inventory().controls().all(|f| f.action.is_err()));
    }
    attr(&path, "affected_cpus", "2 3");
    fs::rename(path.join("scaling_governor"), path.join("original")).unwrap();
    symlink("original", path.join("scaling_governor")).unwrap();
    assert!(rig.inventory().partial);
    fs::remove_file(path.join("scaling_governor")).unwrap();
    fs::hard_link(path.join("original"), path.join("scaling_governor")).unwrap();
    assert!(rig.inventory().partial);
    assert_eq!(read(&path, "original"), "schedutil\n");
    symlink(&path, rig.policy(9)).unwrap();
    assert!(rig.inventory().partial);
}

fn state_after_gate(rig: &Rig, gate: Gate) -> Inventory {
    let (state, gate) = capture(&rig.sys(), || gate).unwrap();
    state.inventory(&gate)
}
