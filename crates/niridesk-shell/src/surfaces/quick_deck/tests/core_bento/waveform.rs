//! Exercise waveform signatures and live GTK behavior without sampling hardware.
//! Missing GPU counters must not leave a stale curve or hide independent sensors.

use super::*;

#[test]
fn quick_deck_cairo_waveforms_clamp_dedup_and_render_cleanly() {
    let mut ring = VecDeque::new();
    for i in 0..40 {
        push_waveform_sample(&mut ring, (i as f32) * 5.0 - 10.0);
    }
    assert_eq!(ring.len(), MAX_WAVEFORM_SAMPLES);
    assert!(ring.iter().all(|&v| (0.0..=100.0).contains(&v)));
    push_waveform_sample(&mut ring, f32::NAN);
    assert_eq!(ring.back().copied(), Some(0.0));

    let t1 = sample_telemetry(24.0, Some(38.0));
    let t2 = sample_telemetry(25.0, Some(38.0));
    assert_eq!(
        compute_telemetry_sample_signature(&t1),
        compute_telemetry_sample_signature(&t1)
    );
    assert_ne!(
        compute_telemetry_sample_signature(&t1),
        compute_telemetry_sample_signature(&t2)
    );

    // Render 0, 1, 2, and full 28-sample waveforms onto an offscreen Cairo ARGB32 surface
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 24).unwrap();
    let cr = cairo::Context::new(&surf).unwrap();
    for count in [0usize, 1, 2, 28] {
        let mut samples = VecDeque::new();
        for idx in 0..count {
            push_waveform_sample(&mut samples, ((idx * 17) % 100) as f32);
        }
        draw_compact_waveform(
            &cr,
            320.0,
            24.0,
            &samples,
            Rgb::new(57, 197, 187),
            Rgb::new(16, 20, 28),
            Rgb::new(90, 100, 120),
        );
    }

    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckWaveUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        model.telemetry = Some(t1.clone());
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 1);
        assert_eq!(deck.media_telemetry.gpu_history.borrow().len(), 1);
        assert!(deck.media_telemetry.gpu_wave.property::<bool>("visible"));

        // Identical snapshot must not append duplicate points
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 1);

        // Loss of the usage counter must not fabricate an idle sample. The
        // same clock and memory values must still notice recovery at zero.
        let mut active = sample_telemetry(24.0, Some(0.0));
        let mut unknown = active.clone();
        unknown.gpus[0].busy_percent = None;
        assert_ne!(
            compute_telemetry_sample_signature(&active),
            compute_telemetry_sample_signature(&unknown)
        );
        model.telemetry = Some(unknown);
        deck.sync_from_model(&model);
        assert!(deck.media_telemetry.gpu_history.borrow().is_empty());
        assert!(deck.media_telemetry.gpu_value_text().starts_with('—'));
        assert!(!deck.media_telemetry.gpu_wave.property::<bool>("visible"));
        active.gpus[0].busy_percent = Some(-0.0);
        model.telemetry = Some(active);
        deck.sync_from_model(&model);
        assert_eq!(
            deck.media_telemetry.gpu_history.borrow().back().copied(),
            Some(0.0)
        );
        assert!(
            deck.media_telemetry
                .gpu_value_text()
                .trim_start()
                .starts_with("0%")
        );
        assert!(deck.media_telemetry.gpu_wave.property::<bool>("visible"));

        // GPU-less snapshot gracefully hides `gpu_wave`
        model.telemetry = Some(sample_telemetry(41.0, None));
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 4);
        assert!(!deck.media_telemetry.gpu_wave.property::<bool>("visible"));
    });
}
