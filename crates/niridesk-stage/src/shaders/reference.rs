//! CPU reference SDF and smooth-minimum math mirroring `RAIL_OPTICAL_STAGE_FS`.
//!
//! # Responsibilities
//! - Provides deterministic CPU implementations [`cpu_squircle_sdf_grad`] and [`cpu_smin`] so
//!   unit tests and `--self-test` can verify gradient stability and continuity without an EGL
//!   context.
//!
//! # Key Invariants
//! - Uses `m = max(qx, qy)` factoring to prevent `pow(qx, p_exp)` overflow/underflow and NaNs near
//!   squircle corner seams.
//! - Always clamps exponent `p_exp` to `[2.0, 8.0]` (falling back to `4.0` on non-finite input).
//!
//! # Non-Responsibilities
//! - Does NOT execute on the GPU or manage render state.

/// Numerically stable CPU reference squircle SDF and closed-form unit outward gradient.
///
/// Mirrors `squircle_sdf_grad` in [`super::RAIL_OPTICAL_STAGE_FS`] identically for deterministic
/// testing. Returns `(signed_distance, [grad_x, grad_y])`.
pub fn cpu_squircle_sdf_grad(
    px: f32,
    py: f32,
    hx: f32,
    hy: f32,
    r: f32,
    p_exp: f32,
) -> (f32, [f32; 2]) {
    let eps = 1e-6_f32;
    let p = if p_exp.is_finite() {
        p_exp.clamp(2.0, 8.0)
    } else {
        4.0
    };
    let safe_hx = if hx.is_finite() { hx.max(0.0) } else { 0.0 };
    let safe_hy = if hy.is_finite() { hy.max(0.0) } else { 0.0 };
    let max_r = safe_hx.min(safe_hy);
    let radius = if r.is_finite() {
        r.clamp(0.0, max_r)
    } else {
        0.0
    };
    let inner_x = (safe_hx - radius).max(0.0);
    let inner_y = (safe_hy - radius).max(0.0);

    let sx = if px >= 0.0 { 1.0_f32 } else { -1.0_f32 };
    let sy = if py >= 0.0 { 1.0_f32 } else { -1.0_f32 };
    let qx = px.abs() - inner_x;
    let qy = py.abs() - inner_y;

    if qx > 0.0 && qy > 0.0 {
        let m = qx.max(qy);
        if m <= eps {
            let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
            return (-radius, [sx * inv_sqrt2, sy * inv_sqrt2]);
        }
        let ax = qx / m;
        let ay = qy / m;
        let k_pow = (ax.powf(p) + ay.powf(p)).max(eps);
        let lp = m * k_pow.powf(1.0 / p);
        let scale = k_pow.powf((1.0 - p) / p);
        let gx = ax.powf(p - 1.0) * scale;
        let gy = ay.powf(p - 1.0) * scale;
        let g_len = (gx * gx + gy * gy).sqrt().max(eps);
        (lp - radius, [(gx / g_len) * sx, (gy / g_len) * sy])
    } else {
        let d = qx.max(qy) - radius;
        if qx > qy {
            (d, [sx, 0.0])
        } else {
            (d, [0.0, sy])
        }
    }
}

/// Polynomial smooth-minimum (`smin`) for metaball pill morphing.
pub fn cpu_smin(a: f32, b: f32, k: f32) -> f32 {
    let kk = if k.is_finite() { k.max(1e-6) } else { 1e-6 };
    let h_raw = 0.5 + 0.5 * (b - a) / kk;
    let h = if h_raw.is_nan() {
        0.0
    } else {
        h_raw.clamp(0.0, 1.0)
    };
    b + (a - b) * h - kk * h * (1.0 - h)
}
