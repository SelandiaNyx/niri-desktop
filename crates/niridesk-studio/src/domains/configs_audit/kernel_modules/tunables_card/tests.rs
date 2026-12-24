//! Unit tests for `kernel_modules::tunables_card`.

use super::clamp_parallel_downloads;

#[test]
fn clamp_parallel_downloads_guards_non_finite_and_bounds() {
    assert_eq!(clamp_parallel_downloads(f64::NAN), 5);
    assert_eq!(clamp_parallel_downloads(f64::INFINITY), 5);
    assert_eq!(clamp_parallel_downloads(f64::NEG_INFINITY), 5);
    assert_eq!(clamp_parallel_downloads(-5.0), 1);
    assert_eq!(clamp_parallel_downloads(0.0), 1);
    assert_eq!(clamp_parallel_downloads(5.4), 5);
    assert_eq!(clamp_parallel_downloads(32.0), 32);
    assert_eq!(clamp_parallel_downloads(100.0), 32);
}
