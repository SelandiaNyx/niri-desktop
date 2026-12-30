//! Exercise GPU widget state across missing counters, sleep, removal and recovery.
//! Synthetic snapshots only. These tests never poll host devices.

use super::*;

#[test]
fn apply_telemetry_snapshot_resets_all_gpu_widgets_when_gpu_disappears() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let w = make_test_widgets();
            let cpu_hist = RefCell::new(SampleBuf::new());
            let gpu_hist = RefCell::new(SampleBuf::new());

            // Populate every GPU widget from a live snapshot first.
            let with_gpu = make_test_snapshot(vec![make_test_gpu()]);
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &with_gpu, loc);
            assert_eq!(w.gpu_name_lbl.text().as_str(), "Test GPU Alpha");
            assert_eq!(w.gpu_big_lbl.text().as_str(), "64.5%");
            assert_eq!(w.vram_val_lbl.text().as_str(), "4.00GiB / 8.00GiB");
            assert!((w.vram_bar.fraction() - 0.5).abs() < 1e-12);
            assert_eq!(w.gpu_clock_badge.text().as_str(), "2100MHz");
            assert_eq!(w.gpu_watts_badge.text().as_str(), "123.4W");
            assert_eq!(w.gpu_temps_badge.text().as_str(), "67°C");
            assert_eq!(w.gpu_fan_badge.text().as_str(), format_fan_badge(1500, loc));
            assert!(!w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert_eq!(gpu_hist.borrow().len(), 1);

            let mut changed = with_gpu.clone();
            for (counter, label, count) in [
                (None, "—", 0),
                (Some(-0.0), "00.0%", 1),
                (Some(f32::NAN), "—", 0),
            ] {
                changed.gpus[0].busy_percent = counter;
                apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &changed, loc);
                assert_eq!(w.gpu_big_lbl.text().as_str(), label);
                assert_eq!(gpu_hist.borrow().len(), count);
                assert_eq!(w.gpu_temps_badge.text().as_str(), "67°C");
                assert_eq!(w.vram_val_lbl.text().as_str(), "4.00GiB / 8.00GiB");
            }

            // Drop the GPU and ensure no stale name, metric, bar, badge, or history survives.
            let no_gpu = make_test_snapshot(Vec::new());
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &no_gpu, loc);
            let exp_name = tr(loc, "显卡设备", "Graphics Processor");
            let exp_vram_title = tr(loc, "显存 / 共享内存：", "GPU Memory:");
            let exp_fan = tr(loc, "未检测到显卡", "No GPU");
            for txt in [exp_name, exp_vram_title, exp_fan] {
                assert_eq!(validate_single_language_copy(loc, txt), Ok(()));
            }
            assert_eq!(w.gpu_name_lbl.text().as_str(), exp_name);
            assert_eq!(w.gpu_big_lbl.text().as_str(), "—");
            assert_eq!(w.vram_title.text().as_str(), exp_vram_title);
            assert_eq!(w.vram_val_lbl.text().as_str(), "—");
            assert_eq!(w.vram_bar.fraction(), 0.0);
            assert!(w.vram_bar.fraction().is_sign_positive());
            assert_eq!(w.gpu_clock_badge.text().as_str(), "—");
            assert_eq!(w.gpu_watts_badge.text().as_str(), "—");
            assert_eq!(w.gpu_temps_badge.text().as_str(), "—");
            assert_eq!(w.gpu_fan_badge.text().as_str(), exp_fan);
            assert!(w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert!(gpu_hist.borrow().is_empty());

            for (state, copy) in [
                (Some(true), tr(loc, "显卡休眠中", "GPU asleep")),
                (None, tr(loc, "暂停采样", "Sampling paused")),
            ] {
                let mut paused = make_test_gpu();
                paused.runtime_suspended = state;
                let snapshot = make_test_snapshot(vec![paused.clone()]);
                apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &snapshot, loc);
                assert_eq!(w.gpu_fan_badge.text().as_str(), copy);
                assert_eq!(w.gpu_watts_badge.text().as_str(), "—");
                assert!(gpu_hist.borrow().is_empty());
                let hybrid = make_test_snapshot(vec![paused, make_test_gpu()]);
                assert_eq!(hybrid.primary_gpu().unwrap().runtime_suspended, Some(false));
            }
            // Recover cleanly when a GPU returns.
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &with_gpu, loc);
            assert_eq!(w.gpu_name_lbl.text().as_str(), "Test GPU Alpha");
            assert!(!w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert_eq!(gpu_hist.borrow().len(), 1);
        }
    });
}
