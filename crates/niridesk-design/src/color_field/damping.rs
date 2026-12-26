//! Temporal OKLCH geodesic color-field damping, scene-cut detection (Bhattacharyya distance +
//! `ΔE_oklab`), deadzone hysteresis, and low-chroma hue locking.
//!
//! ## What This Module Owns
//! - [`ColorFieldDampingConfig`], [`ColorFieldDamper`], and [`DampedColorOutput`] preventing
//!   micro-flicker and hue jitter across consecutive keyframes or wallpaper updates.
//! - [`bhattacharyya_distance`] comparing 16-bin luminance histograms.
//!
//! ## What This Module Does NOT Own
//! - Pixel quantization (`quantize/`), SHA-256 disk caching (`cache.rs`), or theme solving (`mod.rs`).

use crate::contrast::Rgb;

use super::quantize::ColorFieldFrame;

/// Tuning parameters for temporal OKLCH geodesic smoothing and scene-cut detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorFieldDampingConfig {
    /// Histogram Bhattacharyya distance threshold triggering immediate scene-cut mode.
    pub scene_cut_bhattacharyya: f64,
    /// `ΔE_oklab` jump threshold triggering immediate scene-cut mode.
    pub scene_cut_delta_e: f64,
    /// Perceptual deadzone below which tiny frame-to-frame drift is suppressed (`changed = false`).
    pub deadzone_delta_e: f64,
    /// First-order exponential damping time constant (`seconds`) during continuous motion.
    pub tau_secs: f64,
    /// Fast damping time constant (`seconds`) immediately after a scene cut.
    pub scene_cut_tau_secs: f64,
    /// Chroma below which previous hue angle is locked to prevent neutral hue jitter.
    pub low_chroma_lock: f64,
}

impl Default for ColorFieldDampingConfig {
    fn default() -> Self {
        Self {
            scene_cut_bhattacharyya: 0.38,
            scene_cut_delta_e: 0.22,
            deadzone_delta_e: 0.025,
            tau_secs: 1.6,
            scene_cut_tau_secs: 0.35,
            low_chroma_lock: 0.03,
        }
    }
}

/// Output produced by one step of [`ColorFieldDamper`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DampedColorOutput {
    pub seed: Rgb,
    pub changed: bool,
    pub scene_cut: bool,
    pub delta_e: f64,
    pub bhattacharyya: f64,
}

/// Stateful temporal smoother in cylindrical OKLCH space.
#[derive(Debug, Clone)]
pub struct ColorFieldDamper {
    cfg: ColorFieldDampingConfig,
    current_oklch: Option<(f64, f64, f64)>,
    last_emitted: Option<Rgb>,
    last_valid_hue_deg: f64,
    last_hist: Option<[f32; 16]>,
}

impl ColorFieldDamper {
    pub fn new(cfg: ColorFieldDampingConfig) -> Self {
        Self {
            cfg,
            current_oklch: None,
            last_emitted: None,
            last_valid_hue_deg: 205.0,
            last_hist: None,
        }
    }

    pub fn reset(&mut self) {
        self.current_oklch = None;
        self.last_emitted = None;
        self.last_hist = None;
    }

    /// Feed a newly sampled [`ColorFieldFrame`] with elapsed seconds `dt_secs`.
    pub fn step(&mut self, frame: &ColorFieldFrame, dt_secs: f64) -> DampedColorOutput {
        let target_rgb = frame.primary_seed();
        let (tl, tc, raw_th) = target_rgb.to_oklch();

        // Low-chroma hue lock prevents gray/white scenes from spinning the hue wheel randomly.
        let th = if tc < self.cfg.low_chroma_lock {
            self.last_valid_hue_deg
        } else {
            self.last_valid_hue_deg = raw_th;
            raw_th
        };

        let bhat = self
            .last_hist
            .map_or(0.0, |prev| bhattacharyya_distance(&prev, &frame.luma_hist));
        self.last_hist = Some(frame.luma_hist);

        let Some((cl, cc, ch)) = self.current_oklch else {
            self.current_oklch = Some((tl, tc, th));
            let emitted = Rgb::from_oklch(tl, tc, th);
            self.last_emitted = Some(emitted);
            return DampedColorOutput {
                seed: emitted,
                changed: true,
                scene_cut: true,
                delta_e: 1.0,
                bhattacharyya: bhat,
            };
        };

        let cur_rgb = Rgb::from_oklch(cl, cc, ch);
        let jump_de = cur_rgb.delta_e_oklab(target_rgb);
        let scene_cut = bhat > self.cfg.scene_cut_bhattacharyya
            || jump_de > self.cfg.scene_cut_delta_e;

        let dt = if dt_secs.is_finite() {
            dt_secs.max(0.0)
        } else {
            0.0
        };
        let raw_tau = if scene_cut {
            self.cfg.scene_cut_tau_secs
        } else {
            self.cfg.tau_secs
        };
        let tau = if raw_tau.is_finite() {
            raw_tau.max(1e-3)
        } else {
            1.0
        };
        let alpha = if dt <= 0.0 {
            if scene_cut { 1.0 } else { 0.0 }
        } else {
            (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0)
        };

        // Shortest-arc OKLCH hue interpolation avoids crossing muddy gray in the middle.
        let nl = cl + (tl - cl) * alpha;
        let nc = cc + (tc - cc) * alpha;
        let nh = lerp_hue_shortest_deg(ch, th, alpha);
        self.current_oklch = Some((nl, nc, nh));

        let next_rgb = Rgb::from_oklch(nl, nc, nh);
        let emitted_de = self
            .last_emitted
            .map_or(1.0, |prev| prev.delta_e_oklab(next_rgb));

        let changed = scene_cut || emitted_de >= self.cfg.deadzone_delta_e;
        let seed = if changed {
            self.last_emitted = Some(next_rgb);
            next_rgb
        } else {
            self.last_emitted.unwrap_or(next_rgb)
        };

        DampedColorOutput {
            seed,
            changed,
            scene_cut,
            delta_e: emitted_de,
            bhattacharyya: bhat,
        }
    }
}

/// Bhattacharyya distance `-ln(sum(sqrt(p_i * q_i)))` between two normalized 16-bin histograms.
pub fn bhattacharyya_distance(p: &[f32; 16], q: &[f32; 16]) -> f64 {
    let finite_nonneg = |v: f32| if v.is_finite() { f64::from(v.max(0.0)) } else { 0.0 };
    let sp: f64 = p.iter().map(|&v| finite_nonneg(v)).sum();
    let sq: f64 = q.iter().map(|&v| finite_nonneg(v)).sum();
    if !sp.is_finite() || !sq.is_finite() || sp <= 1e-9 || sq <= 1e-9 {
        return 0.0;
    }
    let mut bc = 0.0_f64;
    for i in 0..16 {
        let pi = finite_nonneg(p[i]) / sp;
        let qi = finite_nonneg(q[i]) / sq;
        bc += (pi * qi).sqrt();
    }
    let clamped = bc.clamp(1e-9, 1.0);
    (-clamped.ln()).max(0.0)
}

/// Shortest-arc angular interpolation between two degree angles (`0.0..360.0`), returning `0.0`
/// for non-finite endpoint angles and treating non-finite `t` as `0.0`.
pub fn lerp_hue_shortest_deg(from_deg: f64, to_deg: f64, t: f64) -> f64 {
    if !from_deg.is_finite() || !to_deg.is_finite() {
        return 0.0;
    }
    let alpha = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let mut delta = (to_deg - from_deg).rem_euclid(360.0);
    if delta > 180.0 {
        delta -= 360.0;
    }
    (from_deg + delta * alpha).rem_euclid(360.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with(seed: Rgb, hist: [f32; 16]) -> ColorFieldFrame {
        ColorFieldFrame {
            seeds: vec![seed],
            edge_luma_p95: [0.2; 4],
            mean_luma: 0.2,
            luma_hist: hist,
        }
    }

    #[test]
    fn damper_suppresses_deadzone_and_detects_scene_cut() {
        let mut dark_hist = [0.0_f32; 16];
        dark_hist[1] = 1.0;
        let mut bright_hist = [0.0_f32; 16];
        bright_hist[14] = 1.0;

        let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());
        let first = damper.step(&frame_with(Rgb::hex("#39c5bb"), dark_hist), 0.0);
        assert!(first.changed && first.scene_cut);

        // Micro drift within deadzone must be suppressed (`changed == false`).
        let tiny = damper.step(&frame_with(Rgb::hex("#3ac6bc"), dark_hist), 0.25);
        assert!(!tiny.changed, "micro drift should stay inside deadzone");
        assert!(!tiny.scene_cut);

        // Abrupt scene cut triggers `scene_cut == true` via Bhattacharyya + ΔE.
        let cut = damper.step(&frame_with(Rgb::hex("#e05a47"), bright_hist), 0.5);
        assert!(cut.scene_cut);
        assert!(cut.changed);
        assert!(cut.bhattacharyya > 0.38);
    }

    #[test]
    fn low_chroma_hue_lock_and_shortest_arc_wrap_work() {
        assert!((lerp_hue_shortest_deg(350.0, 10.0, 0.5) - 0.0).abs() < 1e-6);
        assert!((lerp_hue_shortest_deg(10.0, 350.0, 0.5) - 0.0).abs() < 1e-6);

        let hist = [1.0 / 16.0; 16];
        let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());
        damper.step(&frame_with(Rgb::hex("#39c5bb"), hist), 0.0);
        let saved_hue = damper.last_valid_hue_deg;

        // Neutral gray frame (C < 0.03) must preserve `last_valid_hue_deg`.
        damper.step(&frame_with(Rgb::hex("#7d7f80"), hist), 0.5);
        assert!((damper.last_valid_hue_deg - saved_hue).abs() < 1e-6);
    }

    #[test]
    fn damping_math_guards_non_finite_histograms_and_angles() {
        let mut bad_p = [0.0_f32; 16];
        bad_p[0] = f32::INFINITY;
        bad_p[1] = f32::NAN;
        let q = [1.0 / 16.0; 16];
        assert_eq!(bhattacharyya_distance(&bad_p, &q), 0.0);
        assert!(bhattacharyya_distance(&q, &q).is_finite());

        assert_eq!(lerp_hue_shortest_deg(f64::NAN, 120.0, 0.5), 0.0);
        assert_eq!(lerp_hue_shortest_deg(30.0, f64::INFINITY, 0.5), 0.0);
        assert!((lerp_hue_shortest_deg(30.0, 120.0, f64::NAN) - 30.0).abs() < 1e-9);
    }

    #[test]
    fn damper_dt_extreme_negative_nan_inf_stays_finite_and_stable() {
        let hist = [1.0 / 16.0; 16];
        let base_seed = Rgb::hex("#39c5bb");
        let drift_seed = Rgb::hex("#2a9d96"); // ΔE ≈ 0.117 (above deadzone 0.025, below cut 0.22).
        let cut_seed = Rgb::hex("#e05a47"); // ΔE ≈ 0.304 (above scene_cut 0.22).

        // Initial frame with non-finite, negative, or huge dt stays finite and emits immediately.
        for bad_dt in [-100.0, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
            let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());
            let first = damper.step(&frame_with(base_seed, hist), bad_dt);
            assert!(first.changed && first.scene_cut);
            assert!(first.delta_e.is_finite() && first.bhattacharyya.is_finite());
        }

        // Continuous non-scene-cut frames sanitize negative/NaN/Inf dt to 0.0 (hold previous seed).
        let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());
        let anchor = damper.step(&frame_with(base_seed, hist), 0.0).seed;
        for bad_dt in [-10.0, -1e-6, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let out = damper.step(&frame_with(drift_seed, hist), bad_dt);
            assert!(!out.scene_cut, "drift must not trip scene cut for dt={bad_dt}");
            assert!(!out.changed, "sanitized dt=0 must hold previous color for dt={bad_dt}");
            assert_eq!(out.seed, anchor);
            assert!(out.delta_e.is_finite() && out.bhattacharyya.is_finite());
        }

        // Extreme positive dt saturates alpha to 1.0 and lands cleanly on the target color.
        let snapped = damper.step(&frame_with(drift_seed, hist), f64::MAX);
        assert!(!snapped.scene_cut);
        assert!(snapped.changed);
        assert!(snapped.delta_e.is_finite() && snapped.bhattacharyya.is_finite());
        assert!(snapped.seed.delta_e_oklab(drift_seed) <= 0.015);

        // Scene-cut with negative/NaN/Inf dt snaps immediately (alpha = 1.0) without NaN/Inf.
        for bad_dt in [-5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut cut_damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());
            cut_damper.step(&frame_with(base_seed, hist), 0.0);
            let cut = cut_damper.step(&frame_with(cut_seed, hist), bad_dt);
            assert!(cut.scene_cut && cut.changed);
            assert!(cut.delta_e.is_finite() && cut.bhattacharyya.is_finite());
            assert!(cut.seed.delta_e_oklab(cut_seed) <= 0.015);
        }
    }

    #[test]
    fn damper_extreme_tau_and_hue_lerp_t_guards_remain_bounded() {
        let hist = [1.0 / 16.0; 16];
        let seed_a = Rgb::hex("#39c5bb");
        let seed_b = Rgb::hex("#2a9d96");

        for bad_tau in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let cfg = ColorFieldDampingConfig {
                tau_secs: bad_tau,
                scene_cut_tau_secs: bad_tau,
                ..ColorFieldDampingConfig::default()
            };
            let mut damper = ColorFieldDamper::new(cfg);
            damper.step(&frame_with(seed_a, hist), 0.0);
            let out = damper.step(&frame_with(seed_b, hist), 0.5);
            assert!(out.delta_e.is_finite() && out.bhattacharyya.is_finite());
        }

        // Clamped/non-finite interpolation factor `t` stays strictly inside `[0.0, 360.0)`.
        assert!((lerp_hue_shortest_deg(30.0, 120.0, -5.0) - 30.0).abs() < 1e-9);
        assert!((lerp_hue_shortest_deg(30.0, 120.0, 5.0) - 120.0).abs() < 1e-9);
        assert!((lerp_hue_shortest_deg(-10.0, 20.0, f64::INFINITY) - 350.0).abs() < 1e-9);
        assert!((lerp_hue_shortest_deg(30.0, 120.0, f64::NEG_INFINITY) - 30.0).abs() < 1e-9);
    }
}
