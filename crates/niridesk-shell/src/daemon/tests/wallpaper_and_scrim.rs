//! Wallpaper color extraction race guard, damper, persistence, and adaptive scrim tests.

use super::*;

#[test]
fn wallpaper_color_extraction_race_guard_discards_stale_gen_and_path() {
    use super::domain_pipelines::is_stale_wallpaper_color_result;

    // Matching generation and path is accepted.
    assert!(!is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(5),
        "/walls/new.png",
    ));
    // Older generation from a slower background worker is rejected even if path somehow repeats.
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(4),
        "/walls/new.png",
    ));
    // Mismatched path is rejected for both static workers and wallpaperd first-frame events.
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(5),
        "/walls/old.png",
    ));
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/video_b.mp4"),
        Some("/walls/video_b.mp4"),
        None,
        "/walls/video_a.mp4",
    ));
    // Video event with `generation: None` and matching path is accepted.
    assert!(!is_stale_wallpaper_color_result(
        5,
        Some("/walls/video_b.mp4"),
        Some("/walls/video_b.mp4"),
        None,
        "/walls/video_b.mp4",
    ));
}

#[test]
fn wallpaper_color_damper_suppresses_deadzone_and_snaps_on_scene_cut() {
    use niridesk_design::{ColorFieldDamper, ColorFieldDampingConfig};

    use super::domain_pipelines::step_wallpaper_color_damper;

    let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());

    // Empty / invalid seeds degrade safely to `None`.
    assert!(step_wallpaper_color_damper(&mut damper, &[], None, None, false, 0.2).is_none());
    assert!(
        step_wallpaper_color_damper(
            &mut damper,
            &["not-a-color".to_string()],
            None,
            None,
            false,
            0.2,
        )
        .is_none()
    );

    // First frame snaps immediately and seeds the damper.
    let first = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.2; 4]),
        Some(0.20),
        false,
        0.0,
    )
    .expect("first color frame");
    assert!(first.changed && first.scene_cut);
    assert_eq!(first.seed.to_hex(), "#39c5bb");

    // Tiny micro-drift within deadzone is suppressed (`changed == false`).
    let tiny = step_wallpaper_color_damper(
        &mut damper,
        &["#3ac6bc".to_string()],
        Some([0.2; 4]),
        Some(0.21),
        false,
        0.25,
    )
    .expect("tiny drift frame");
    assert!(!tiny.changed, "micro drift must be suppressed by deadzone");
    assert!(!tiny.scene_cut);

    // Non-finite and oversized dt values stay safely clamped without NaN.
    let clamped_nan = step_wallpaper_color_damper(
        &mut damper,
        &["#3ac6bc".to_string()],
        Some([0.2; 4]),
        Some(0.21),
        false,
        f64::NAN,
    )
    .expect("nan dt frame");
    assert!(!clamped_nan.changed);
    let clamped_huge = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.2; 4]),
        Some(0.20),
        false,
        999.0,
    )
    .expect("huge dt frame");
    assert!(!clamped_huge.changed);

    // Upstream `mean_luma` jump triggers histogram Bhattacharyya scene cut even with same seed.
    let luma_cut = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.92; 4]),
        Some(0.92),
        false,
        0.5,
    )
    .expect("luma jump frame");
    assert!(luma_cut.scene_cut);
    assert!(luma_cut.changed);
    assert!(luma_cut.bhattacharyya > 0.38);

    // Explicit upstream `scene_cut == true` snaps immediately even for moderate color change.
    let snap = step_wallpaper_color_damper(
        &mut damper,
        &["#e05a47".to_string()],
        Some([0.45; 4]),
        Some(0.45),
        true,
        0.05,
    )
    .expect("upstream scene cut frame");
    assert!(snap.scene_cut && snap.changed);
    assert_eq!(snap.seed.to_hex(), "#e05a47");
}

#[test]
fn wallpaper_color_persistence_and_apply_guards_skip_redundant_writes() {
    use super::domain_pipelines::{should_apply_damped_seed, should_persist_dynamic_seeds};

    let existing = vec!["#39c5bb".to_string(), "#1f6f8b".to_string()];
    assert!(!should_persist_dynamic_seeds(
        &existing,
        &["#39C5BB".to_string(), "#1F6F8B".to_string()]
    ));
    assert!(should_persist_dynamic_seeds(
        &existing,
        &["#39c5bb".to_string(), "#ff6b6b".to_string()]
    ));
    assert!(should_persist_dynamic_seeds(
        &existing,
        &["#39c5bb".to_string()]
    ));

    // Suppressed damper output never triggers live theme reload.
    assert!(!should_apply_damped_seed(Some("#e05a47"), "#e05a47", false));
    assert!(!should_apply_damped_seed(Some("#39c5bb"), "#e05a47", false));
    // Identical seed never triggers redundant live theme reload on startup/cache hit.
    assert!(!should_apply_damped_seed(Some("#39c5bb"), "#39C5BB", true));
    // Changed seed differing from active seed DOES apply.
    assert!(should_apply_damped_seed(Some("#39c5bb"), "#e05a47", true));
    assert!(should_apply_damped_seed(None, "#39c5bb", true));
}

#[test]
fn adaptive_scrim_opacity_boost_and_css_protect_dark_and_light_edges() {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    use super::domain_pipelines::{
        MAX_ADAPTIVE_SCRIM_BOOST, adaptive_scrim_opacity_boost, generate_adaptive_scrim_css,
        permille_to_unit_f32, unit_f32_to_permille,
    };

    assert_eq!(unit_f32_to_permille(0.875), 875);
    assert_eq!(unit_f32_to_permille(f32::NAN), 0);
    assert!((permille_to_unit_f32(875) - 0.875).abs() < 1e-6);

    // Mid-tone neutral backdrop requires zero scrim boost in either polarity.
    assert_eq!(adaptive_scrim_opacity_boost([0.5; 4], true), 0.0);
    assert_eq!(adaptive_scrim_opacity_boost([0.5; 4], false), 0.0);

    // Dark mode ramps smoothly above 0.65 and caps at +0.14.
    assert_eq!(adaptive_scrim_opacity_boost([0.65; 4], true), 0.0);
    let mid_dark_boost = adaptive_scrim_opacity_boost([0.825, 0.2, 0.2, 0.2], true);
    assert!(
        (mid_dark_boost - 0.07).abs() < 0.002,
        "expected ~0.07 boost for single 0.825 bright edge, got {mid_dark_boost}"
    );
    assert!(
        (adaptive_scrim_opacity_boost([1.0; 4], true) - MAX_ADAPTIVE_SCRIM_BOOST).abs() < 1e-6
    );
    assert_eq!(
        adaptive_scrim_opacity_boost([f32::NAN, f32::INFINITY, 0.2, 0.2], true),
        0.0
    );

    // Light mode reinforces frosted backing below 0.35 and caps at +0.14.
    assert_eq!(adaptive_scrim_opacity_boost([0.35; 4], false), 0.0);
    let single_dark_boost = adaptive_scrim_opacity_boost([0.9, 0.0, 0.9, 0.9], false);
    assert!((single_dark_boost - MAX_ADAPTIVE_SCRIM_BOOST).abs() < 1e-6);
    assert_eq!(
        adaptive_scrim_opacity_boost([f32::NAN, 0.8, 0.8, 0.8], false),
        0.0
    );

    // Pure GTK 4.12 static CSS emitted only when boost > 0.001.
    let dark_theme =
        default_preset().resolve_with_overrides(ColorMode::Dark, EyeCareMode::Comfort, false, None, None);
    assert!(generate_adaptive_scrim_css(&dark_theme, 0.0).is_empty());
    assert!(generate_adaptive_scrim_css(&dark_theme, f32::NAN).is_empty());
    let css = generate_adaptive_scrim_css(&dark_theme, MAX_ADAPTIVE_SCRIM_BOOST);
    assert!(css.contains(".nd-rail-island"));
    assert!(css.contains(".nd-quick-deck"));
    assert!(css.contains(".nd-osd-pill"));
    assert!(!css.contains("var(--"), "adaptive scrim CSS must be GTK 4.12 flattened");
    assert!(!css.contains("color-mix("), "adaptive scrim CSS must not emit color-mix()");
    assert!(!css.contains("NaN"));

    // Non-finite elevation opacities fall back to opaque 1.000 rather than NaN/0.000.
    let mut bad_theme = dark_theme;
    bad_theme.elevation.rail_opacity = f32::NAN;
    bad_theme.elevation.deck_opacity = f32::INFINITY;
    bad_theme.elevation.osd_opacity = f32::NEG_INFINITY;
    let bad_css = generate_adaptive_scrim_css(&bad_theme, MAX_ADAPTIVE_SCRIM_BOOST);
    assert!(!bad_css.contains("NaN"));
    assert!(!bad_css.contains("0.000)"));
    assert_eq!(bad_css.matches("1.000)").count(), 4);
}

#[test]
fn wallpaper_color_field_ready_updates_scrim_without_mutating_user_opacity_override() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ColorDamperTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;
        model.snapshot.wallpaper_path = Some("/walls/bright-snow.png".to_string());

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);
        coord.borrow_mut().expected_wallpaper_color_path = Some("/walls/bright-snow.png".to_string());
        coord.borrow_mut().wallpaper_color_gen = 1;

        handle_ui_event(
            &coord,
            UiEvent::WallpaperColorFieldReady {
                generation: Some(1),
                path: "/walls/bright-snow.png".to_string(),
                seeds_hex: vec!["#39c5bb".to_string(), "#1f6f8b".to_string()],
                edge_luma_p95_permille: Some([950, 900, 880, 910]),
                mean_luma_permille: Some(820),
                scene_cut: true,
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.last_edge_luma_p95, Some([0.95, 0.90, 0.88, 0.91]));
            assert!(guard.last_applied_scrim_key.is_some());
            assert!(
                guard.model.theme.opacity_override.is_none(),
                "adaptive scrim must NEVER corrupt user opacity_override"
            );
            assert!(
                guard.model.gtk_warnings.is_empty(),
                "adaptive scrim CSS warnings: {:?}",
                guard.model.gtk_warnings
            );
        }

        let prev_key = coord.borrow().last_applied_scrim_key;
        handle_ui_event(
            &coord,
            UiEvent::WallpaperColorFieldReady {
                generation: Some(1),
                path: "/walls/bright-snow.png".to_string(),
                seeds_hex: vec!["#39c5bb".to_string(), "#1f6f8b".to_string()],
                edge_luma_p95_permille: Some([950, 900, 880, 910]),
                mean_luma_permille: Some(820),
                scene_cut: false,
            },
        );
        assert_eq!(coord.borrow().last_applied_scrim_key, prev_key);
    });
}

