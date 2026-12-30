//! Project independent usage and temperature readings into protocol metrics.
//! Synthetic snapshots only. These tests never poll host devices.

use super::*;

#[test]
fn telemetry_extraction_guards_temp_boundaries_and_net_log_scale() {
    let bad = make_tele(
        f32::NAN,
        Some(f32::INFINITY),
        f32::NAN,
        Some(999.0),
        f32::NEG_INFINITY,
    );
    let m = extract_telemetry_metrics(Some(&bad));
    assert!(!m.gpu_busy_available);
    assert!(!extract_telemetry_metrics(None).gpu_busy_available);
    assert_eq!(
        (m.cpu_pct, m.cpu_temp_c, m.gpu_pct, m.gpu_temp_c, m.mem_pct),
        (0, None, 0, None, 0)
    );
    assert_eq!(m.net_pct, 0);

    let edge_out = make_tele(0.0, Some(-40.0), 0.0, Some(150.0), 0.0);
    let m_out = extract_telemetry_metrics(Some(&edge_out));
    assert!(m_out.gpu_busy_available);
    assert_eq!(m_out.gpu_pct, 0);
    let mut absent = edge_out.clone();
    absent.gpus[0].busy_percent = None;
    absent.gpus[0].pkg_temp_c = Some(48.0);
    let missing = extract_telemetry_metrics(Some(&absent));
    assert!(!missing.gpu_busy_available);
    assert_eq!(missing.gpu_temp_c, Some(48));
    assert_eq!((m_out.cpu_temp_c, m_out.gpu_temp_c), (None, None));

    let mut edge_in = make_tele(12.6, Some(-39.9), 99.6, Some(149.9), 50.0);
    edge_in.network.rx_bytes_per_sec = 1;
    let m_in = extract_telemetry_metrics(Some(&edge_in));
    assert_eq!(
        (m_in.cpu_pct, m_in.cpu_temp_c, m_in.gpu_pct, m_in.gpu_temp_c),
        (13, Some(-40), 100, Some(150))
    );
    assert_eq!(m_in.net_pct, 8);

    edge_in.network.tx_bytes_per_sec = u64::MAX;
    assert_eq!(extract_telemetry_metrics(Some(&edge_in)).net_pct, 100);
}
