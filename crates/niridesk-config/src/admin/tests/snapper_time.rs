//! Offline admin transactions. All unit files, peer overrides, user IDs and
//! rollback receipts belong exclusively to the private fixture.
use super::*;
use niridesk_config::snapper_time::{Context, Schedule, Weekday};

const TARGET: Target = Target::SnapperTimeline;
const TIMER: &str = "usr/lib/systemd/system/snapper-timeline.timer";
const SERVICE: &str = "usr/lib/systemd/system/snapper-timeline.service";
const ORDERING: &str =
    "usr/lib/systemd/system/snapper-timeline.timer.d/10-snapper-sync-override.conf";
const CUSTOM: &str = "etc/systemd/system/snapper-timeline.timer.d/60-local.conf";
const TIMER_BODY: &str = "[Unit]\nDescription=Timeline of Snapper Snapshots\nDocumentation=man:snapper(8) man:snapper-configs(5)\n\n[Timer]\nOnCalendar=hourly\n\n[Install]\nWantedBy=timers.target\n";
const SERVICE_BODY: &str = "[Unit]\nDescription=Timeline of Snapper Snapshots\nRequires=dbus.service\nAfter=dbus.service\n[Service]\nType=simple\nExecStart=/usr/lib/snapper/systemd-helper --timeline\nPrivateNetwork=true\n";
const SYNC: &str = "[Unit]\nAfter=snapper-sync.service\n";

fn write(fx: &Test, path: &str, body: &str) {
    let path = fx.path.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

fn fixture() -> Test {
    let fx = Test::new();
    fs::create_dir_all(fx.path.join("etc/systemd/system")).unwrap();
    write(&fx, TIMER, TIMER_BODY);
    write(&fx, SERVICE, SERVICE_BODY);
    write(&fx, ORDERING, SYNC);
    fx
}

fn proposed(fx: &Test, body: &str) -> Request {
    let mut request = fx.proposal(TARGET, body);
    let image = fx.install.current(TARGET).unwrap();
    request.base = Context::inspect(
        &fx.path,
        niridesk_fs::effective_uid(),
        rustix::process::getegid().as_raw(),
        image.as_ref(),
    )
    .unwrap()
    .version(image.as_ref());
    request
}

fn submit(fx: &Test, req: &Request, body: Option<&str>) -> io::Result<String> {
    fx.install.submit_observed(
        req,
        ACTOR,
        body.map(str::to_owned),
        &|_| panic!("unexpected daemon"),
        &fx.path,
    )
}

fn inverse(req: &Request, base: String, before: Option<&str>) -> Request {
    Request {
        target: TARGET,
        operation: Operation::Undo,
        nonce: req.nonce.clone(),
        base,
        desired: proof::content(TARGET.id(), before),
    }
}

#[test]
fn independent_scope_save_default_and_single_authorized_undo() {
    let weekly = Schedule::Weekly {
        weekday: Weekday::Friday,
        hour: 18,
        minute: 5,
    }
    .render()
    .unwrap();
    let inherit = Schedule::Default.render().unwrap();
    for (before, after) in [
        (None, weekly.as_str()),
        (Some(weekly.as_str()), inherit.as_str()),
    ] {
        let fx = fixture();
        if let Some(old) = before {
            fx.write(TARGET, old);
        }
        let request = proposed(&fx, after);
        let version = submit(&fx, &request, Some(after)).unwrap();
        assert_eq!(version, proposed(&fx, after).base);
        assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), after);
        let undo = inverse(&request, version, before);
        assert!(
            fx.install
                .submit_observed(&undo, ACTOR + 1, None, &|_| panic!(), &fx.path)
                .is_err()
        );
        submit(&fx, &undo, None).unwrap();
        assert_eq!(fs::read_to_string(fx.path(TARGET)).ok().as_deref(), before);
        assert!(submit(&fx, &undo, None).is_err());
        assert_eq!(fs::read_to_string(fx.path.join(ORDERING)).unwrap(), SYNC);
        assert!(
            !fx.path
                .join("etc/systemd/system/snapper-cleanup.timer.d")
                .exists()
        );
    }
}

#[test]
fn never_overwrite_a_local_schedule_or_service() {
    let body = Schedule::Hourly { minute: 25 }.render().unwrap();
    for (path, content) in [
        (CUSTOM, "[Timer]\nOnBootSec=1h\n"),
        (
            "run/systemd/system/snapper-.timer.d/10-prefix.conf",
            "[Timer]\nOnCalendar=daily\n",
        ),
        (
            "etc/systemd/system/timer.d/50-user.conf",
            "[Timer]\nOnUnitActiveSec=1h\n",
        ),
        (
            "usr/lib/systemd/system/snapper-timeline.timer.d/70-niridesk-time.conf",
            "",
        ),
        ("etc/systemd/system/snapper-timeline.timer", TIMER_BODY),
        (
            "run/systemd/system.control/snapper-timeline.service.d/clock.conf",
            "[Unit]\nDescription=changed",
        ),
        ("etc/systemd/system/snapper-timeline.service", SERVICE_BODY),
        (TIMER, "[Timer]\nOnCalendar=hourly\nOnBootSec=10m\n"),
        (SERVICE, "[Service]\nExecStart=/usr/bin/false\n"),
        (
            ORDERING,
            "[Unit]\nAfter=snapper-sync.service\n[Timer]\nOnCalendar=daily\n",
        ),
    ] {
        let fx = fixture();
        let request = proposed(&fx, &body);
        write(&fx, path, content);
        assert!(submit(&fx, &request, Some(&body)).is_err(), "{path}");
        assert!(!fx.path(TARGET).exists());
        assert_eq!(fs::read_to_string(fx.path.join(path)).unwrap(), content);
    }
    let fx = fixture();
    let req = proposed(&fx, &body);
    let custom = format!("{body}# manual\n");
    fx.write(TARGET, &custom);
    assert!(submit(&fx, &req, Some(&body)).is_err());
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), custom);
}

#[test]
fn stale_replacement_mask_and_foreign_peer_after_exchange_are_safe() {
    let fx = fixture();
    let old = Schedule::Daily { hour: 4, minute: 0 }.render().unwrap();
    let body = Schedule::Hourly { minute: 55 }.render().unwrap();
    fx.write(TARGET, &old);
    let stale = proposed(&fx, &body);
    fs::remove_file(fx.path.join(TIMER)).unwrap();
    write(&fx, TIMER, TIMER_BODY);
    assert!(submit(&fx, &stale, Some(&body)).is_err());
    let req = proposed(&fx, &body);
    let mask = fx.path.join("etc/systemd/system/snapper-timeline.timer");
    symlink("missing", &mask).unwrap();
    assert!(submit(&fx, &req, Some(&body)).is_err());
    fs::remove_file(mask).unwrap();
    let hook = || {
        assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), body);
        write(&fx, CUSTOM, "[Timer]\nOnCalendar=weekly\n");
    };
    let install = Install {
        etc: fx.install.etc.reopen().unwrap(),
        state: fx.install.state.reopen().unwrap(),
        modules: &available,
        after_publish: Some(&hook),
    };
    assert!(
        install
            .submit_observed(&req, ACTOR, Some(body.clone()), &|_| panic!(), &fx.path)
            .is_err()
    );
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), old);
    assert!(fx.path.join(CUSTOM).exists());
}

#[test]
fn rejecting_rogue_bodies_and_rechecking_peers_before_undo() {
    let fx = fixture();
    let good = Schedule::Daily {
        hour: 6,
        minute: 25,
    }
    .render()
    .unwrap();
    let bad = format!("{good}OnBootSec=1s\n");
    assert!(submit(&fx, &proposed(&fx, &bad), Some(&bad)).is_err());
    let req = proposed(&fx, &good);
    let installed = submit(&fx, &req, Some(&good)).unwrap();
    write(&fx, CUSTOM, "[Timer]\nOnActiveSec=2s\n");
    assert!(submit(&fx, &inverse(&req, installed, None), None).is_err());
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), good);
}

#[test]
fn skip_unrelated_units_and_enablement_but_protect_alias_dropins() {
    let fx = fixture();
    let root = fx.path.join("etc/systemd/system");
    let relative = "/usr/lib/systemd/system/snapper-timeline.timer";
    fs::create_dir(root.join("timers.target.wants")).unwrap();
    symlink(
        relative,
        root.join("timers.target.wants/snapper-timeline.timer"),
    )
    .unwrap();
    symlink("unrelated.service", root.join("other.service")).unwrap();
    symlink("/dev/null", root.join("other.timer")).unwrap();
    write(
        &fx,
        "etc/systemd/system/local.timer.d/01-clock.conf",
        "[Timer]\nOnCalendar=daily\n",
    );
    let body = Schedule::Hourly { minute: 4 }.render().unwrap();
    let req = proposed(&fx, &body);
    for (name, destination) in [
        ("local.timer", relative),
        ("local.service", "snapper-timeline.service"),
    ] {
        let alias = root.join(name);
        symlink(destination, &alias).unwrap();
        assert!(submit(&fx, &req, Some(&body)).is_err());
        assert!(!fx.path(TARGET).exists());
        fs::remove_file(alias).unwrap();
    }
    submit(&fx, &req, Some(&body)).unwrap();
    assert_eq!(fs::read_to_string(fx.path(TARGET)).unwrap(), body);
}
