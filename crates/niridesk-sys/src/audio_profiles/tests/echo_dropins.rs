//! Echo drop-in readback, unknown configurations, and symlink rejection.
//! Both editor writes and passive status use private synthetic roots.

use super::*;
use crate::ConfigFilesManager;
use std::os::unix::fs::symlink;

#[tokio::test]
async fn echo_cancel_dropin_roundtrips_and_toggles_cleanly_in_temp_dir() {
    let tmp = PrivateStage::in_runtime("niridesk-echo-cancel-test").unwrap();
    let custom = EchoCancelOptions {
        noise_suppression: true,
        gain_control: false,
        high_pass_filter: true,
        voice_detection: false,
        monitor_mode: true,
    };

    let manager = ConfigFilesManager::isolated_audio_manager(tmp.path());
    let original = manager.open_document("app.pipewire_echo_cancel").unwrap();
    let first = manager
        .save_document(&original, &render_echo_cancel_conf(&custom))
        .await
        .unwrap();
    let conf_path = tmp.path().join(PIPEWIRE_ECHO_CANCEL_REL);
    assert_eq!(
        fs::metadata(&conf_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let txt = fs::read_to_string(&conf_path).unwrap();
    assert_eq!(parse_echo_cancel_conf(&txt), Some(custom));

    let status =
        probe_echo_cancel_status_in(tmp.path(), true, true, true, EasyEffectsStatus::default());
    assert!(status.conf_installed);
    assert!(status.is_supported());
    assert!(status.runtime_node_active);
    assert_eq!(status.options, custom);

    // Overwriting existing drop-in persists updated options atomically.
    let updated = EchoCancelOptions {
        noise_suppression: false,
        ..custom
    };
    let changed = manager
        .save_document(&first, &render_echo_cancel_conf(&updated))
        .await
        .unwrap();
    assert_eq!(
        probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default(),)
            .options,
        updated
    );

    let undo = manager.undo_document(&changed).await.unwrap();
    assert_eq!(undo.text(), txt);
    assert_eq!(fs::read_to_string(&conf_path).unwrap(), txt);
}

#[test]
fn echo_cancel_write_and_probe_handle_corrupt_oversized_and_blocked_paths() {
    let tmp = PrivateStage::in_runtime("niridesk-echo-cancel-edge").unwrap();
    let conf_path = tmp.path().join(PIPEWIRE_ECHO_CANCEL_REL);

    // Absent drop-in yields default options.
    let absent = probe_echo_cancel_status_in(
        tmp.path(),
        false,
        false,
        false,
        EasyEffectsStatus::default(),
    );
    assert!(!absent.conf_installed);
    assert!(!absent.is_supported());
    assert_eq!(absent.options, EchoCancelOptions::default());

    // Corrupt / unrelated text is not an active managed configuration.
    fs::create_dir_all(conf_path.parent().unwrap()).unwrap();
    fs::write(&conf_path, "# corrupt content\n").unwrap();
    let corrupt =
        probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default());
    assert!(!corrupt.conf_installed);
    assert_eq!(corrupt.options, EchoCancelOptions::default());

    // Oversized drop-in (> 256 KiB) triggers bounded read fallback to defaults.
    let mut huge = String::from("libpipewire-module-echo-cancel\nmonitor.mode = false\n");
    huge.push_str(&"#".repeat(260 * 1024));
    fs::write(&conf_path, huge).unwrap();
    let oversized =
        probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default());
    assert!(!oversized.conf_installed);
    assert_eq!(oversized.options, EchoCancelOptions::default());

    // Dangling and live symlinks at conf_path must be rejected by both write and probe.
    fs::remove_file(&conf_path).unwrap();
    let missing_target = tmp.path().join("does-not-exist.conf");
    symlink(&missing_target, &conf_path).unwrap();
    let manager = ConfigFilesManager::isolated_audio_manager(tmp.path());
    assert!(manager.open_document("app.pipewire_echo_cancel").is_err());
    assert!(fs::symlink_metadata(&conf_path).is_ok());
    assert!(
        !probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default())
            .conf_installed
    );
    let real_target = tmp.path().join("real-target.conf");
    fs::write(
        &real_target,
        "libpipewire-module-echo-cancel\nmonitor.mode = false\n",
    )
    .unwrap();
    fs::remove_file(&conf_path).unwrap();
    symlink(&real_target, &conf_path).unwrap();
    let sym_st =
        probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default());
    assert!(!sym_st.conf_installed);
    assert_eq!(sym_st.options, EchoCancelOptions::default());

    // Parent path blocked by regular file must return Err on enable.
    let blocked = PrivateStage::in_runtime("niridesk-echo-cancel-blocked").unwrap();
    fs::write(blocked.path().join("pipewire"), b"not-a-dir").unwrap();
    assert!(
        ConfigFilesManager::isolated_audio_manager(blocked.path())
            .open_document("app.pipewire_echo_cancel")
            .is_err()
    );
}
