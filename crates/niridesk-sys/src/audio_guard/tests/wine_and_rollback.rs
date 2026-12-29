//! Offline SPA-JSON rendering, all-client Pulse floor and name sanitization.
//! Atomic lifecycle, symlinks and failure recovery live in review/tests.rs.

use super::super::{
    parse_pw_dump_high_rate_usb_sinks, render_pipewire_pulse_wine_guard_conf,
    render_wireplumber_usb_guard_conf,
};
use super::{ALL_17_BIDI, sample_sink, usb_node};
use serde_json::json;

#[test]
fn spa_json_escape_and_display_name_strip_controls_and_bidi() {
    let dump = r#"[
      {
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "media.class": "Audio/Sink",
            "device.api": "alsa",
            "device.bus": "usb",
            "node.name": "alsa_output.usb-\"evil\"\\DAC\t\u0007\u202E",
            "node.nick": "HiRes\t\nDAC\u0007\u202E Pro"
          },
          "params": {
            "Format": [ { "rate": 192000 } ]
          }
        }
      }
    ]"#;
    let sinks = parse_pw_dump_high_rate_usb_sinks(dump);
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].display_name, "HiRes DAC Pro");
    let rendered = render_wireplumber_usb_guard_conf(&sinks);
    assert!(rendered.contains("node.name = \"alsa_output.usb-\\\"evil\\\"\\\\DAC\""));
    assert!(!rendered.contains('\u{202E}'));
    assert!(!rendered.contains('\x07'));
}

#[test]
fn render_wireplumber_handles_empty_and_multiple_sinks_formatting() {
    let empty = render_wireplumber_usb_guard_conf(&[]);
    assert!(empty.contains("monitor.alsa.rules = [\n]\n"));
    assert!(!empty.contains("disable-batch"));

    let s1 = sample_sink("alsa_output.usb-First", 96_000, 512, 512);
    let s2 = sample_sink("alsa_output.usb-Second", 384_000, 512, 512);
    let rendered = render_wireplumber_usb_guard_conf(&[s1, s2]);
    assert!(rendered.contains("  },\n  {\n"));
    assert!(!rendered.contains("  },\n]\n"));
    assert!(rendered.contains("  }\n]\n"));
    assert!(rendered.contains("node.name = \"alsa_output.usb-First\""));
    assert!(rendered.contains("api.alsa.period-size = 512"));
    assert!(rendered.contains("api.alsa.headroom = 1024"));
    assert!(rendered.contains("node.name = \"alsa_output.usb-Second\""));
    assert!(rendered.contains("api.alsa.period-size = 2048"));
    assert!(rendered.contains("api.alsa.headroom = 4096"));
    assert!(!rendered.contains("disable-batch"));
}

#[test]
fn render_pipewire_pulse_wine_guard_conf_exact_contract() {
    let expected = "\
# Managed by NiriDesk Studio — Universal Wine/Proton/Game PipeWire-Pulse Buffer Floor
# Prevents PulseAudio clients (e.g. Wine/Wwise) from requesting fragile 128/256 quanta
# under heavy GPU/shader compilation load while keeping latency at ~10.67 ms.
pulse.properties = {
pulse.min.req     = 512/48000
pulse.min.quantum = 512/48000
}
";
    let rendered = render_pipewire_pulse_wine_guard_conf();
    assert_eq!(rendered, expected);
    assert_eq!(rendered.matches('{').count(), rendered.matches('}').count());
    assert!(!rendered.contains("force-rate"));
    assert!(!rendered.contains("max.quantum"));
    assert!(!rendered.contains("disable-batch"));
}

#[test]
fn all_17_bidi_and_c0_c1_controls_stripped_in_renderer_and_display_name() {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);

    for ch in ALL_17_BIDI.into_iter().chain(controls) {
        let dump = json!([usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": format!("alsa_output.usb-\"q\"\\s{ch}x"),
                "node.nick": format!("HiRes{ch}Pro")
            }),
            json!({ "Format": [{ "rate": 192000 }] })
        )])
        .to_string();

        let sinks = parse_pw_dump_high_rate_usb_sinks(&dump);
        assert_eq!(sinks.len(), 1, "ch={ch:?}");
        let expected_nick = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "HiRes Pro"
        } else {
            "HiResPro"
        };
        assert_eq!(sinks[0].display_name, expected_nick, "ch={ch:?}");

        let rendered = render_wireplumber_usb_guard_conf(&sinks);
        let name_lines: Vec<&str> = rendered
            .lines()
            .filter(|l| l.contains("node.name ="))
            .collect();
        assert_eq!(
            name_lines,
            ["        node.name = \"alsa_output.usb-\\\"q\\\"\\\\sx\""],
            "ch={ch:?}"
        );
        assert!(!name_lines[0].contains(ch), "leaked ch={ch:?}");
    }
}
