//! Geometry and independent sensor behavior when a GPU has no comparable usage sample.
//! These tests build the display list only. No graphics device or display is opened.

use super::*;

#[test]
fn unknown_usage_hides_only_its_meter_and_measured_zero_keeps_one() {
    let pal = test_palette(ColorMode::Dark);
    for vertical in [false, true] {
        for compact in [false, true] {
            let draw = |available: bool| {
                let state = StageRailState {
                    gpu_pct: if available { 0 } else { 95 },
                    gpu_busy_available: available,
                    ..base_state()
                };
                let mut sink = Sink::default();
                let end = emit_telemetry_cells(
                    sink.as_out(),
                    &state,
                    &pal,
                    vertical,
                    compact,
                    0,
                    0,
                    62,
                    4.0,
                    None,
                );
                assert_eq!(sink.hit_boxes.len(), 4);
                assert!(sink.texts.iter().any(|t| t.text == "48°"));
                assert!(!sink.texts.iter().any(|t| t.text == "95%"));
                (sink, end)
            };
            let (unknown, before) = draw(false);
            let (idle, after) = draw(true);
            assert_eq!(before, after);
            assert!(unknown.texts.iter().any(|t| t.text == "—"));
            assert!(!unknown.texts.iter().any(|t| t.text == "0%"));
            assert!(idle.texts.iter().any(|t| t.text == "0%"));
            assert_eq!(
                idle.meters.len(),
                unknown.meters.len() + usize::from(vertical || !compact)
            );
        }
    }
}
