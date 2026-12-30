//! Hermetic tests for `runtime::init_and_ipc::fast_init` Tokio runtime
//! construction, [`StudioRuntime::resolve_primary_output`], and
//! [`StudioRuntime::initialize_fast`] / read-only IPC socket invariants.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::DaemonRequest;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Mutex, oneshot};

use super::super::StudioRuntime;
use super::super::workers::build_studio_tokio_runtime;
use super::{assert_send_static_future, mk_output};

#[test]
fn build_studio_tokio_runtime_runs_async_future() {
    let rt = build_studio_tokio_runtime().unwrap();
    let result = rt.block_on(async { 40_u32 + 2 });
    assert_eq!(result, 42);
}

#[test]
fn build_studio_tokio_runtime_enables_worker_name_io_and_time() {
    let rt = build_studio_tokio_runtime().unwrap();
    let rt_clone = Arc::clone(&rt);
    drop(rt);

    let worker_name = rt_clone.block_on(async {
        let handle = tokio::spawn(async { std::thread::current().name().map(str::to_string) });
        handle.await.expect("spawned task joins cleanly")
    });
    assert_eq!(worker_name.as_deref(), Some("niridesk-studio-io"));

    // Verify both time and io drivers are active.
    let (local_port, timed_out) = rt_clone.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("tcp bind succeeds");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        let expired = tokio::time::timeout(
            Duration::from_millis(5),
            tokio::time::sleep(Duration::from_secs(10)),
        )
        .await
        .is_err();
        (port, expired)
    });
    assert!(local_port > 0);
    assert!(timed_out);
}

#[test]
fn build_studio_tokio_runtime_handles_concurrent_oneshot_and_mutex_tasks() {
    let rt = build_studio_tokio_runtime().unwrap();
    let total = rt.block_on(async {
        let acc = Arc::new(Mutex::new(0_u64));
        let mut rxs = Vec::with_capacity(16);
        for i in 1_u64..=16 {
            let (tx, rx) = oneshot::channel::<u64>();
            let acc_c = Arc::clone(&acc);
            tokio::spawn(async move {
                let mut guard = acc_c.lock().await;
                *guard += i;
                let _ = tx.send(i);
            });
            rxs.push(rx);
        }
        let mut seen_sum = 0_u64;
        for rx in rxs {
            seen_sum += rx.await.expect("oneshot delivers");
        }
        let locked_sum = *acc.lock().await;
        assert_eq!(seen_sum, locked_sum);
        locked_sum
    });
    assert_eq!(total, 136);
}

#[test]
fn resolve_primary_output_handles_empty_preferred_logical_and_fallback() {
    assert!(StudioRuntime::resolve_primary_output(&[], None).is_none());
    assert!(StudioRuntime::resolve_primary_output(&[], Some("DP-1")).is_none());

    let outputs = [
        mk_output("OUT-A", None),
        mk_output("OUT-B", Some(1.0)),
        mk_output("OUT-C", Some(2.0)),
        mk_output("OUT-B", Some(1.5)),
    ];

    // Preferred name wins even when it has no logical config.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("OUT-A")).map(|o| o.name.as_str()),
        Some("OUT-A")
    );
    // Duplicate preferred name returns the first matching entry.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("OUT-B"))
            .and_then(|o| o.logical.as_ref())
            .map(|l| l.scale),
        Some(1.0)
    );
    // Unknown or empty preferred name falls back to the first output with logical geometry.
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("MISSING")).map(|o| o.name.as_str()),
        Some("OUT-B")
    );
    assert_eq!(
        StudioRuntime::resolve_primary_output(&outputs, Some("")).map(|o| o.name.as_str()),
        Some("OUT-B")
    );

    // When no output has logical geometry, fall back to the first output.
    let disabled = [mk_output("DIS-1", None), mk_output("DIS-2", None)];
    assert_eq!(
        StudioRuntime::resolve_primary_output(&disabled, None).map(|o| o.name.as_str()),
        Some("DIS-1")
    );
}

#[test]
fn initialize_fast_invariants_and_send_daemon_ipc_respects_read_only_mode() {
    let (mut rt, init) = StudioRuntime::initialize_fast(true).unwrap();
    let init_clone = init.clone();
    assert!(rt.read_only_mode);
    assert!(!init_clone.daemon_online);
    assert!(init_clone.daemon_pid.is_none());
    assert!(init_clone.primary_output_name.is_none());
    assert!(init_clone.color_swatches.is_empty());
    assert!(init_clone.notification_rules.is_empty());
    assert!(init_clone.desktop_apps.is_empty());
    assert!(init_clone.wifi_aps.is_empty());
    assert!(init_clone.top_cpu_procs.is_empty());

    let scale = rt.theme_state.borrow().output_scale;
    assert!(scale.is_finite() && (0.5..=4.0).contains(&scale));
    if init_clone.available_timezones.is_empty() {
        assert!(init_clone.clock_timezone.is_empty() && init_clone.clock_sync_system_tz);
    } else {
        assert!(
            init_clone
                .available_timezones
                .contains(&init_clone.clock_timezone)
        );
    }
    assert_eq!(init_clone.clock_timezone, init_clone.clock_timezone.trim());
    assert_eq!(
        init_clone.available_timezones.iter().any(|tz| tz == "UTC"),
        niridesk_sys::is_valid_iana_timezone("UTC")
    );
    let unique_tz: HashSet<&str> = init_clone
        .available_timezones
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(unique_tz.len(), init_clone.available_timezones.len());

    // Compile-time proof that hydration future is `Send + 'static`.
    let fut = rt.build_hydration_future(init);
    assert_send_static_future(&fut);
    drop(fut);

    // Point socket_path at an isolated temp UnixListener so no host socket is touched.
    let sandbox = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let sock_path = sandbox.path().join("test.sock");
    let rt_handle = Arc::clone(&rt.tokio_rt);
    std::sync::Arc::make_mut(&mut rt.services).socket_path = sock_path.clone();

    let (ro_connected, rw_delivered) = rt_handle.block_on(async {
        let listener = UnixListener::bind(&sock_path).expect("bind temp unix socket");

        // read_only_mode = true must skip IPC entirely.
        rt.send_daemon_ipc(DaemonRequest::Launcher);
        let ro_accept = tokio::time::timeout(Duration::from_millis(80), listener.accept()).await;

        // read_only_mode = false must deliver a non-empty frame to our temp listener.
        let mut writable = rt.clone();
        writable.read_only_mode = false;
        writable.send_daemon_ipc(DaemonRequest::Launcher);
        let rw_ok = match tokio::time::timeout(Duration::from_millis(400), listener.accept()).await
        {
            Ok(Ok((mut stream, _))) => {
                use tokio::io::AsyncReadExt;
                let mut buf = [0_u8; 64];
                matches!(
                    tokio::time::timeout(Duration::from_millis(200), stream.read(&mut buf)).await,
                    Ok(Ok(n)) if n > 0
                )
            }
            _ => false,
        };
        (ro_accept.is_ok(), rw_ok)
    });

    assert!(
        !ro_connected,
        "read_only_mode must never connect to IPC socket"
    );
    assert!(
        rw_delivered,
        "writable mode must send IPC frame to temp socket"
    );
}

#[test]
fn replacement_window_keeps_session_write_guards_and_private_ui_state() {
    let workers = crate::runtime::StudioWorkers::start().unwrap();
    let (first, _) = StudioRuntime::prepare_in(true, workers.clone()).attach();
    let guard = first.package_write_lock.clone().try_lock_owned().unwrap();
    let theme = first.theme_state.clone();
    drop(first);
    let (second, _) = StudioRuntime::prepare_in(true, workers.clone()).attach();
    assert!(!std::rc::Rc::ptr_eq(&theme, &second.theme_state));
    assert!(Arc::ptr_eq(&workers.tokio_rt, &second.tokio_rt));
    assert!(second.package_write_lock.try_lock().is_err());
    drop(guard);
    assert!(second.package_write_lock.try_lock().is_ok());
    // An independent diagnostic runtime cannot inherit the GUI lock.
    let _guard = second.package_write_lock.try_lock().unwrap();
    assert!(
        crate::runtime::StudioWorkers::start()
            .unwrap()
            .package_write_lock
            .try_lock()
            .is_ok()
    );
}
