//! Exact closed-form damped harmonic oscillators and mandatory `adaptive_fade` controller.
//!
//! # Why Closed-Form Instead of Euler Integration
//! Frame pacing on Arch Wayland spans 60 Hz, 144 Hz, 160 Hz, 240 Hz, and variable refresh rates.
//! Semi-implicit Euler drifts noticeably across refresh rates and can destabilize under large
//! wakeup `dt` spikes. Solving the linear 2nd-order ODE analytically guarantees identical
//! trajectories across single large steps and arbitrary sub-steps while preserving exact
//! `(position, velocity)` continuity during mid-flight target retargeting.
//!
//! # Locked Constraint #3 (`adaptive_fade`)
//! [`AdaptiveRefractionController`] enforces smooth attenuation to strictly `0.0` whenever an
//! opaque maximized or tiled window touches the Rail edge, preventing optical bleed and keeping
//! WCAG AAA contrast intact.
//!
//! # Non-Responsibilities
//! - Does NOT read compositor state, schedule timers, or upload GPU uniforms.

/// Natural frequency (`omega_n`, rad/s) and damping ratio (`zeta`) for an analytical spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    pub stiffness_omega_n: f32,
    pub damping_ratio_zeta: f32,
}

impl SpringParams {
    /// Fast, crisp UI transition with slight tactile snap (`zeta = 0.85`).
    pub const SNAPPY: Self = Self {
        stiffness_omega_n: 26.0,
        damping_ratio_zeta: 0.85,
    };

    /// Critically damped optical glass morphing with zero overshoot (`zeta = 1.0`).
    pub const SPATIAL_GLASS: Self = Self {
        stiffness_omega_n: 18.0,
        damping_ratio_zeta: 1.0,
    };

    /// Smooth overdamped fade for `adaptive_fade` attenuation so refraction never rebounds.
    pub const ADAPTIVE_FADE: Self = Self {
        stiffness_omega_n: 20.0,
        damping_ratio_zeta: 1.2,
    };
}

const CRITICAL_EPS: f64 = 1e-4;
const SETTLE_POS_EPS: f64 = 1e-3;
const SETTLE_VEL_EPS: f64 = 1e-2;
/// Defensive upper bound on single-step `dt` to prevent runaway math after system suspend.
const MAX_STEP_DT_SECS: f64 = 2.0;

/// Exact analytical damped harmonic oscillator operating internally in `f64` precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticalSpring {
    position: f64,
    velocity: f64,
    target: f64,
    params: SpringParams,
}

impl AnalyticalSpring {
    /// Construct a spring resting at `initial` with zero velocity.
    pub fn new(initial: f32, params: SpringParams) -> Self {
        let val = sanitize_f32(initial, 0.0);
        Self {
            position: val,
            velocity: 0.0,
            target: val,
            params,
        }
    }

    pub fn params(&self) -> SpringParams {
        self.params
    }

    pub fn set_params(&mut self, params: SpringParams) {
        self.params = params;
    }

    pub fn position(&self) -> f32 {
        self.position as f32
    }

    pub fn velocity(&self) -> f32 {
        self.velocity as f32
    }

    pub fn target(&self) -> f32 {
        self.target as f32
    }

    /// Update the target while preserving exact instantaneous `(position, velocity)`.
    pub fn set_target(&mut self, new_target: f32) {
        self.target = sanitize_f32(new_target, self.target);
    }

    /// Snap immediately to `value` with zero velocity.
    pub fn snap_to(&mut self, value: f32) {
        let v = sanitize_f32(value, self.target);
        self.position = v;
        self.target = v;
        self.velocity = 0.0;
    }

    /// Return `true` when position and velocity are within settle tolerances.
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < SETTLE_POS_EPS && self.velocity.abs() < SETTLE_VEL_EPS
    }

    /// Advance the spring analytically by `dt_secs`.
    ///
    /// When `reduced_motion` is `true`, snaps immediately to `target` with zero velocity.
    pub fn step(&mut self, dt_secs: f32, reduced_motion: bool) -> f32 {
        if reduced_motion {
            self.position = self.target;
            self.velocity = 0.0;
            return self.position as f32;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.position as f32;
        }
        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
            return self.position as f32;
        }

        let dt = f64::from(dt_secs).min(MAX_STEP_DT_SECS);
        let omega_n = f64::from(self.params.stiffness_omega_n).max(1e-3);
        let zeta = f64::from(self.params.damping_ratio_zeta).max(0.0);

        let x0 = self.position - self.target;
        let v0 = self.velocity;

        let (x_next, v_next) = if (zeta - 1.0).abs() < CRITICAL_EPS {
            // Critically damped: x(t) = (c1 + c2*t) * e^(-w*t)
            let exp_term = (-omega_n * dt).exp();
            let c1 = x0;
            let c2 = v0 + omega_n * x0;
            let x = (c1 + c2 * dt) * exp_term;
            let v = (c2 - omega_n * (c1 + c2 * dt)) * exp_term;
            (x, v)
        } else if zeta < 1.0 {
            // Underdamped: x(t) = e^(-z*w*t) * (c1*cos(wd*t) + c2*sin(wd*t))
            let alpha = zeta * omega_n;
            let omega_d = omega_n * (1.0 - zeta * zeta).sqrt();
            let exp_term = (-alpha * dt).exp();
            let (sin_t, cos_t) = (omega_d * dt).sin_cos();
            let c1 = x0;
            let c2 = (v0 + alpha * x0) / omega_d;
            let x = exp_term * (c1 * cos_t + c2 * sin_t);
            let v = exp_term
                * ((c2 * omega_d - alpha * c1) * cos_t - (c1 * omega_d + alpha * c2) * sin_t);
            (x, v)
        } else {
            // Overdamped: two real negative roots r1, r2.
            let disc = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega_n * (zeta - disc);
            let r2 = -omega_n * (zeta + disc);
            let denom = r1 - r2;
            let c1 = (v0 - r2 * x0) / denom;
            let c2 = (r1 * x0 - v0) / denom;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            let x = c1 * e1 + c2 * e2;
            let v = c1 * r1 * e1 + c2 * r2 * e2;
            (x, v)
        };

        self.position = self.target + x_next;
        self.velocity = v_next;

        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
        }
        self.position as f32
    }
}

/// Enforces mandatory `adaptive_fade` attenuation for Snell bevel refraction and Fresnel rim.
///
/// Maps `window_adjacent = true` (an opaque maximized or tiled window touches the Rail edge)
/// to target fade `0.0`, and clear wallpaper exposure to `1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveRefractionController {
    window_adjacent: bool,
    spring: AnalyticalSpring,
}

impl AdaptiveRefractionController {
    /// Create a controller initialized to its settled state for `window_adjacent`.
    pub fn new(window_adjacent: bool) -> Self {
        let initial = if window_adjacent { 0.0 } else { 1.0 };
        Self {
            window_adjacent,
            spring: AnalyticalSpring::new(initial, SpringParams::ADAPTIVE_FADE),
        }
    }

    pub fn is_window_adjacent(&self) -> bool {
        self.window_adjacent
    }

    /// Update adjacency state. When `reduced_motion` is `true`, snaps immediately to avoid
    /// unnecessary animation frames while preserving the zero-bleed guarantee.
    pub fn set_window_adjacent(&mut self, adjacent: bool, reduced_motion: bool) {
        self.window_adjacent = adjacent;
        let target = if adjacent { 0.0 } else { 1.0 };
        if reduced_motion {
            self.spring.snap_to(target);
        } else {
            self.spring.set_target(target);
        }
    }

    /// Immediately snap fade to `0.0` when a window is adjacent (used on cold start / resize).
    pub fn snap_if_adjacent(&mut self) {
        if self.window_adjacent {
            self.spring.snap_to(0.0);
        }
    }

    /// Advance the fade spring and return the clamped factor in `0.0..=1.0`.
    pub fn step(&mut self, dt_secs: f32, reduced_motion: bool) -> f32 {
        let _ = self.spring.step(dt_secs, reduced_motion);
        self.fade_factor()
    }

    /// Current fade factor clamped strictly to `0.0..=1.0`.
    ///
    /// Guarantees exact `0.0` once settled while `window_adjacent` is `true`.
    pub fn fade_factor(&self) -> f32 {
        if self.window_adjacent && self.spring.is_settled() {
            return 0.0;
        }
        self.spring.position().clamp(0.0, 1.0)
    }

    pub fn is_settled(&self) -> bool {
        self.spring.is_settled()
    }
}

fn sanitize_f32(value: f32, fallback: f64) -> f64 {
    if value.is_finite() {
        f64::from(value)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytical_solution_matches_substeps_across_damping_regimes() {
        let regimes = [
            ("underdamped", SpringParams::SNAPPY),
            ("critical", SpringParams::SPATIAL_GLASS),
            ("overdamped", SpringParams::ADAPTIVE_FADE),
        ];
        for (name, params) in regimes {
            let mut single = AnalyticalSpring::new(0.0, params);
            single.set_target(1.0);
            let mut sub = AnalyticalSpring::new(0.0, params);
            sub.set_target(1.0);

            // Compare a single 1/60 s step against 10 sub-steps of 1/600 s (and also verify
            // equivalence across 60/160/240 Hz sampling).
            let p_single = single.step(1.0 / 60.0, false);
            for _ in 0..10 {
                sub.step(1.0 / 600.0, false);
            }
            assert!(
                (p_single - sub.position()).abs() < 1e-4,
                "{name}: single={p_single} sub={}",
                sub.position()
            );
            assert!(
                (single.velocity() - sub.velocity()).abs() < 1e-3,
                "{name}: vel single={} sub={}",
                single.velocity(),
                sub.velocity()
            );
        }
    }

    #[test]
    fn frame_rate_independence_at_60_160_240_hz() {
        let total_secs = 0.25_f32;
        let sample = |hz: u32| -> f32 {
            let mut s = AnalyticalSpring::new(0.0, SpringParams::SNAPPY);
            s.set_target(100.0);
            let dt = 1.0 / hz as f32;
            let steps = (total_secs * hz as f32).round() as u32;
            for _ in 0..steps {
                s.step(dt, false);
            }
            s.position()
        };
        let p60 = sample(60);
        let p160 = sample(160);
        let p240 = sample(240);
        assert!((p60 - p160).abs() < 1e-3, "p60={p60} p160={p160}");
        assert!((p160 - p240).abs() < 1e-3, "p160={p160} p240={p240}");
    }

    #[test]
    fn mid_flight_retarget_preserves_position_and_velocity() {
        let mut s = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
        s.set_target(1.0);
        s.step(0.05, false);
        let pos_before = s.position();
        let vel_before = s.velocity();
        assert!(vel_before > 0.5);

        s.set_target(0.2);
        assert_eq!(s.position(), pos_before);
        assert_eq!(s.velocity(), vel_before);
        // Zero dt keeps state intact.
        assert_eq!(s.step(0.0, false), pos_before);
    }

    #[test]
    fn convergence_and_reduced_motion_instant_settle() {
        for params in [
            SpringParams::SNAPPY,
            SpringParams::SPATIAL_GLASS,
            SpringParams::ADAPTIVE_FADE,
        ] {
            let mut s = AnalyticalSpring::new(0.0, params);
            s.set_target(1.0);
            for _ in 0..180 {
                s.step(1.0 / 60.0, false);
            }
            assert!(s.is_settled());
            assert_eq!(s.position(), 1.0);
            assert_eq!(s.velocity(), 0.0);
        }

        let mut reduced = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
        reduced.set_target(42.0);
        assert_eq!(reduced.step(1.0 / 160.0, true), 42.0);
        assert!(reduced.is_settled());
        assert_eq!(reduced.velocity(), 0.0);
    }

    #[test]
    fn adaptive_fade_zero_bleed_when_window_adjacent() {
        let mut ctrl = AdaptiveRefractionController::new(false);
        assert_eq!(ctrl.fade_factor(), 1.0);

        // Smooth transition to 0.0 when an opaque window touches the Rail.
        ctrl.set_window_adjacent(true, false);
        let mid = ctrl.step(1.0 / 60.0, false);
        assert!(mid > 0.0 && mid < 1.0, "expected smooth mid fade, got {mid}");

        for _ in 0..120 {
            ctrl.step(1.0 / 60.0, false);
        }
        assert!(ctrl.is_settled());
        assert_eq!(ctrl.fade_factor(), 0.0);

        // Reduced motion snaps immediately to 0.0 / 1.0.
        ctrl.set_window_adjacent(false, true);
        assert_eq!(ctrl.fade_factor(), 1.0);
        ctrl.set_window_adjacent(true, true);
        assert_eq!(ctrl.fade_factor(), 0.0);
        assert!(ctrl.is_settled());

        // snap_if_adjacent zeroes immediately without stepping.
        ctrl.set_window_adjacent(false, true);
        ctrl.set_window_adjacent(true, false);
        ctrl.snap_if_adjacent();
        assert_eq!(ctrl.fade_factor(), 0.0);
    }
}
