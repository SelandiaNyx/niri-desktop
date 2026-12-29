//! CLI preview behavior. Neither --dry-run nor a lighting subcommand can write hardware.

use super::*;

#[test]
fn execute_cli_dry_run_matrix_and_error_boundaries() {
    let rgb_json = execute_cli(CliCommand::RgbSet {
        color: RgbColor::new(0x00, 0xff, 0x7f),
        mode: RgbMode::Breath,
        brightness: 0,
        channel: 7,
        led_count: 16,
        dry_run: true,
        json: true,
    })
    .unwrap();
    let rgb_val: serde_json::Value = serde_json::from_str(&rgb_json).unwrap();
    assert_eq!(
        (
            &rgb_val["dry_run"],
            &rgb_val["channel"],
            &rgb_val["led_count"]
        ),
        (
            &serde_json::json!(true),
            &serde_json::json!(7),
            &serde_json::json!(16)
        )
    );

    for (brightness, channel, led_count) in [(101, 0, 1), (50, 8, 1), (50, 0, 0), (50, 0, 17)] {
        assert!(
            execute_cli(CliCommand::RgbSet {
                color: RgbColor::new(1, 2, 3),
                mode: RgbMode::Static,
                brightness,
                channel,
                led_count,
                dry_run: true,
                json: false,
            })
            .is_err()
        );
    }
    assert!(
        plan_set_mode_dry_run(8, RgbMode::Static, RgbColor::new(1, 2, 3), 50, 1, None).is_err()
    );

    let single_json = execute_cli(CliCommand::RgbSyncTheme {
        mode: RgbMode::Static,
        brightness: 100,
        preset: Some("miku_blueprint".into()),
        include_secondary: false,
        dry_run: true,
        json: true,
    })
    .unwrap();
    assert_eq!(
        serde_json::from_str::<ThemeSyncOutput>(&single_json)
            .unwrap()
            .plans
            .len(),
        1
    );

    let dual_human = execute_cli(CliCommand::RgbSyncTheme {
        mode: RgbMode::Breath,
        brightness: 50,
        preset: Some("miku_blueprint".into()),
        include_secondary: true,
        dry_run: true,
        json: false,
    })
    .unwrap();
    assert!(dual_human.contains("channel=0") && dual_human.contains("channel=1"));

    let mode_json = execute_cli(CliCommand::RgbModePreset {
        desktop_mode: DesktopLightingMode::Eco,
        channel: 0,
        led_count: 1,
        preset: Some("miku_blueprint".into()),
        dry_run: true,
        json: true,
    })
    .unwrap();
    let mode_out: DesktopModeOutput = serde_json::from_str(&mode_json).unwrap();
    assert!(!mode_out.applied && mode_out.skipped_reason.as_deref() == Some("dry-run"));

    let mode_human = execute_cli(CliCommand::RgbModePreset {
        desktop_mode: DesktopLightingMode::Off,
        channel: 0,
        led_count: 1,
        preset: Some("miku_blueprint".into()),
        dry_run: true,
        json: false,
    })
    .unwrap();
    assert!(mode_human.contains("[skipped (dry-run)]"));

    let dpi_out: MouseWriteOutput = serde_json::from_str(
        &execute_cli(CliCommand::MouseDpi {
            dpi: DpiPair::uniform(1600).unwrap(),
            dry_run: true,
            json: true,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(dpi_out.action == "dpi" && dpi_out.dry_run);

    let polling_human = execute_cli(CliCommand::MousePolling {
        rate: PollingRate::Hz125,
        dry_run: true,
        json: false,
    })
    .unwrap();
    assert!(polling_human.contains("[DRY-RUN] Set Razer polling rate to 125 Hz"));
    assert!(
        execute_cli(CliCommand::MouseSleep {
            seconds: 0,
            dry_run: true,
            json: false
        })
        .is_err()
    );
}

#[test]
fn lighting_commands_without_dry_run_still_return_only_explicit_previews() {
    for command in [
        CliCommand::RgbSet {
            color: RgbColor::new(1, 2, 3),
            mode: RgbMode::Static,
            brightness: 85,
            channel: 0,
            led_count: 16,
            dry_run: false,
            json: true,
        },
        CliCommand::RgbSyncTheme {
            mode: RgbMode::Static,
            brightness: 85,
            preset: Some("miku_blueprint".into()),
            include_secondary: true,
            dry_run: false,
            json: true,
        },
        CliCommand::RgbModePreset {
            desktop_mode: DesktopLightingMode::Focus,
            channel: 0,
            led_count: 1,
            preset: Some("miku_blueprint".into()),
            dry_run: false,
            json: true,
        },
    ] {
        let output: serde_json::Value =
            serde_json::from_str(&execute_cli(command).unwrap()).unwrap();
        assert_eq!(output["applied"], false);
        assert_eq!(output["dry_run"], true);
        assert_eq!(
            output["skipped_reason"],
            "device-identity-and-persistence-unverified"
        );
    }
}
