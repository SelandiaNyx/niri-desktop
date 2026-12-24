//! End-to-end `--self-test` verification for `niridesk-greeter`.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_greeter::{
    AuthFlowOutcome, BatteryStatus, ClockSnapshot, ErrorType, GreeterAuthVisualState,
    GreeterBackdropCache, GreeterConfigOptions, GreeterFocus, GreeterFrameParams, KeyPressAction,
    MockGreetdConfig, MockGreetdServer, SecretPasswordBuffer, XkbKeyboardState,
    discover_login_users, discover_sessions, drive_initial_login, harden_locker_process,
    is_process_dumpable, load_greeter_config, parse_desktop_exec, render_greeter_into_shm_buffer,
    render_greeter_preview_png, resolve_sessions_with_override,
};

use super::cli::CliOptions;

pub(super) fn run_self_test(opts: &CliOptions) -> Result<(), String> {
    // 1. Security hardening & volatile-zeroized secret buffer from `niridesk-lock`.
    harden_locker_process().map_err(|e| format!("PR_SET_DUMPABLE=0 failed: {e}"))?;
    if is_process_dumpable() {
        return Err("process remained dumpable after PR_SET_DUMPABLE=0".to_string());
    }

    let mut pw = SecretPasswordBuffer::new();
    pw.push_utf8("niridesk-登录");
    if pw.char_count() != 11 || !pw.pop_char() || pw.char_count() != 10 {
        return Err("SecretPasswordBuffer UTF-8 pop_char failed".to_string());
    }
    let mut secret_bytes = pw.take_secret_bytes();
    if !pw.is_empty() || secret_bytes != "niridesk-登".as_bytes() {
        return Err("SecretPasswordBuffer take_secret_bytes failed".to_string());
    }
    niridesk_greeter::volatile_zeroize(&mut secret_bytes);
    if !secret_bytes.iter().all(|&b| b == 0) {
        return Err("volatile_zeroize failed to wipe secret bytes".to_string());
    }

    // 2. XKB keyboard translation from `niridesk-lock`.
    let mut xkb = XkbKeyboardState::new().ok_or_else(|| "xkb_context_new failed".to_string())?;
    if !xkb.load_default_rmlvo() {
        return Err("failed to compile default XKB RMLVO keymap".to_string());
    }
    if xkb.translate_key_press(28) != KeyPressAction::Submit {
        return Err("XKB Return scancode did not decode to KeyPressAction::Submit".to_string());
    }

    // 3. `.desktop` Exec parser & system session discovery.
    let parsed_exec = parse_desktop_exec(r#""/usr/bin/niri-session" --flag 'a b' %U %%ok"#)
        .map_err(|e| format!("parse_desktop_exec failed: {e}"))?;
    if parsed_exec != vec!["/usr/bin/niri-session", "--flag", "a b", "%ok"] {
        return Err(format!("unexpected parsed_exec: {parsed_exec:?}"));
    }

    let discovered = discover_sessions();
    let (sessions, session_idx) =
        resolve_sessions_with_override(discovered, opts.session.as_deref())
            .map_err(|e| format!("session resolution failed: {e}"))?;
    let active_session = &sessions[session_idx];

    // 4. Real Unix socket mock `greetd` end-to-end authentication & retry test in a private 0o700 dir.
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let private_base = niridesk_sys::fs_safe::private_runtime_or_temp_dir("greeter-selftest")
        .map_err(|e| format!("failed to prepare private self-test dir: {e}"))?;
    let stage_dir = private_base.join(format!("run-{}-{nanos}", std::process::id()));
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage_dir)
            .map_err(|e| format!("failed to create private self-test dir: {e}"))?;
    }
    let _stage_guard = TempDirGuard(stage_dir.clone());
    let mock_sock = stage_dir.join("greetd.sock");
    let server = MockGreetdServer::spawn(
        mock_sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "nd-self-test-secret".to_string(),
            info_banner: None,
            expected_otp: None,
        },
    )
    .map_err(|e| format!("mock greetd server spawn failed: {e}"))?;

    let mut wrong_pw = b"bad-pass".to_vec();
    let bad_res = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut wrong_pw,
        active_session.command.clone(),
        active_session.session_env(),
    )
    .map_err(|e| format!("mock greetd wrong-password roundtrip failed: {e}"))?;
    if !matches!(
        bad_res,
        AuthFlowOutcome::Failed {
            error_type: ErrorType::AuthError,
            ..
        }
    ) {
        return Err("mock greetd did not return AuthError on wrong password".to_string());
    }

    let mut good_pw = b"nd-self-test-secret".to_vec();
    let ok_res = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut good_pw,
        active_session.command.clone(),
        active_session.session_env(),
    )
    .map_err(|e| format!("mock greetd login roundtrip failed: {e}"))?;
    if !matches!(ok_res, AuthFlowOutcome::SessionStarted) {
        return Err("mock greetd did not complete start_session cleanly".to_string());
    }
    let transcript = server.transcript();
    if transcript.cancelled_count != 1
        || transcript.started_cmd.as_ref() != Some(&active_session.command)
    {
        return Err(format!("unexpected mock greetd transcript: {transcript:?}"));
    }

    // 5. Safe config loader & Cairo/Pango offscreen SHM + PNG render check.
    let visual = load_greeter_config(&GreeterConfigOptions {
        config_dir: opts.config_dir.clone(),
        preset_override: opts.preset.clone(),
        mode_override: opts.mode,
        corner_profile_override: opts.corner_profile,
        locale_override: opts.locale,
        wallpaper_override: opts.wallpaper.clone(),
    });
    let (users, user_idx) =
        discover_login_users(opts.user.as_deref().or(visual.default_user.as_deref()));
    let username = &users[user_idx].username;

    let backdrop = GreeterBackdropCache::build(
        960,
        540,
        1.25,
        &visual.theme,
        visual.wallpaper_path.as_deref(),
    )
    .map_err(|e| format!("GreeterBackdropCache build failed: {e}"))?;

    let clock = ClockSnapshot::now_for_locale(visual.locale);
    let mut shm = vec![0_u8; 960 * 540 * 4];
    let params = GreeterFrameParams {
        theme: &visual.theme,
        username,
        multiple_users: users.len() > 1,
        session_name: &active_session.name,
        session_kind: active_session.kind,
        multiple_sessions: sessions.len() > 1,
        clock: &clock,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::TypingSecret { char_count: 6 },
        pam_banner: None,
        pending_power_confirm: None,
        hovered: None,
        caps_lock_active: true,
        layout_short_name: Some("EN"),
        battery: Some(BatteryStatus::from_percent(78, true)),
        scale_factor: 1.25,
        locale: visual.locale,
    };
    let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params)
        .map_err(|e| format!("Cairo/Pango SHM render failed: {e}"))?;
    if hit.session_pill.w <= 0.0 || hit.reboot_pill.w <= 0.0 || hit.poweroff_pill.w <= 0.0 {
        return Err("renderer produced invalid hit regions".to_string());
    }

    let tmp_png = stage_dir.join("preview.png");
    render_greeter_preview_png(
        &tmp_png,
        960,
        540,
        visual.wallpaper_path.as_deref(),
        &params,
    )
    .map_err(|e| format!("PNG preview render failed: {e}"))?;
    let png_bytes =
        niridesk_sys::fs_safe::read_bytes_bounded_strict(&tmp_png, 32 * 1024 * 1024, true)
            .map_err(|e| format!("failed reading preview PNG: {e}"))?;
    if png_bytes.len() < 1024 || &png_bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("rendered preview PNG header/size invalid".to_string());
    }

    println!(
        "niridesk-greeter self-test PASSED (user={username}, session={} [{}], preset={}, locale={}, mock_greetd=ok, cancel_retry=1, png={}B, dumpable=false)",
        active_session.name,
        active_session.exec_raw,
        visual.theme.preset_id,
        visual.locale.as_code(),
        png_bytes.len()
    );
    Ok(())
}
