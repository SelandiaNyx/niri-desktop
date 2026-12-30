//! Read-only login and input properties for Niri in tools/check-monkey.sh.
//! Test-only example. No methods for power, session or keyboard changes.
//! Never consult the default system bus or activate host services.

use std::{env, fs, path::Path, process::ExitCode, time::Duration};

const BROKER: &str = "unix:path=/run/nd-test-system";
struct Login;
#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Login {
    #[zbus(property)]
    fn lid_closed(&self) -> bool {
        false
    }
}

struct Keyboard;
#[zbus::interface(name = "org.freedesktop.locale1")]
impl Keyboard {
    #[zbus(property)]
    fn x11_layout(&self) -> &str {
        "us"
    }
    #[zbus(property)]
    fn x11_model(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn x11_variant(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn x11_options(&self) -> &str {
        ""
    }
}

fn in_fixture() -> bool {
    niridesk_fs::real_uid() != 0
        && env::current_exe().is_ok_and(|path| path == Path::new("/apps/monkey-properties"))
        && Path::new("/probe").is_file()
        && Path::new("/run/system.conf").is_file()
        && env::var("DBUS_SYSTEM_BUS_ADDRESS").as_deref() == Ok(BROKER)
        && !Path::new("/run/dbus/system_bus_socket").exists()
        && env::var_os("OUTER_NET").is_some_and(|outer| {
            !outer.is_empty()
                && fs::read_link("/proc/self/ns/net").is_ok_and(|ns| ns.as_os_str() != outer)
        })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if !in_fixture() {
        return ExitCode::FAILURE;
    }
    // Do not accept a command-line bus address. This literal is created under
    // the new /run mount and is disjoint from both session and system sockets.
    let service = zbus::connection::Builder::address(BROKER)
        .serve_at("/org/freedesktop/login1", Login)
        .serve_at("/org/freedesktop/locale1", Keyboard)
        .name("org.freedesktop.login1")
        .name("org.freedesktop.locale1")
        .build();
    let Ok(Ok(_connection)) = tokio::time::timeout(Duration::from_secs(3), service).await else {
        return ExitCode::FAILURE;
    };
    println!("ready");
    // Normal teardown is by the short-lived PID namespace. Bound an orphan
    // even if a developer has substituted their own sandbox.
    tokio::time::sleep(Duration::from_secs(600)).await;
    ExitCode::SUCCESS
}
