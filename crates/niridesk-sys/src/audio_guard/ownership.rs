//! Three reserved drop-ins are editable only when the *entire document*
//! matches a known template. A matching comment, filename, or module name
//! alone cannot authorize deleting a hand-written rule. The raw configuration
//! editor and the structured controls share this exact policy.

use super::{
    PIPEWIRE_PULSE_WINE_GUARD_REL, WIREPLUMBER_USB_GUARD_REL, render_pipewire_pulse_wine_guard_conf,
};
use crate::audio_profiles::{
    EchoCancelOptions, PIPEWIRE_ECHO_CANCEL_REL, parse_echo_cancel_conf, render_echo_cancel_conf,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioTarget {
    Usb,
    Pulse,
    Echo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioSetting {
    Absent,
    Disabled,
    Usb(usize),
    Pulse,
    Echo(EchoCancelOptions),
    Custom,
}

impl AudioSetting {
    pub fn enabled(self) -> bool {
        matches!(self, Self::Usb(_) | Self::Pulse | Self::Echo(_))
    }
}

impl AudioTarget {
    pub fn id(self) -> &'static str {
        match self {
            Self::Usb => "app.wireplumber_usb_guard",
            Self::Pulse => "app.pipewire_pulse_wine_guard",
            Self::Echo => "app.pipewire_echo_cancel",
        }
    }

    pub fn relative(self) -> &'static str {
        match self {
            Self::Usb => WIREPLUMBER_USB_GUARD_REL,
            Self::Pulse => PIPEWIRE_PULSE_WINE_GUARD_REL,
            Self::Echo => PIPEWIRE_ECHO_CANCEL_REL,
        }
    }

    /// A comment-only fragment is inert. Saving it retains the existing
    /// mode and the same ConfigDocument journal as manual text edits. Undo
    /// of first creation still returns to absence rather than an empty file.
    pub(super) fn inactive(self) -> &'static str {
        match self {
            Self::Usb => "# NiriDesk USB headroom guard disabled\n",
            Self::Pulse => "# NiriDesk PulseAudio buffer floor disabled\n",
            Self::Echo => "# NiriDesk echo cancellation disabled\n",
        }
    }

    pub(crate) fn classify(self, content: Option<&str>) -> AudioSetting {
        let Some(raw) = content else {
            return AudioSetting::Absent;
        };
        if raw == self.inactive() {
            return AudioSetting::Disabled;
        }
        if raw.is_empty()
            || raw.len() > 256 * 1024
            || raw.contains(['\r', '\0'])
            || !raw.ends_with('\n')
        {
            return AudioSetting::Custom;
        }
        match self {
            Self::Echo => parse_echo_cancel_conf(raw)
                .filter(|options| render_echo_cancel_conf(options) == raw)
                .map(AudioSetting::Echo)
                .unwrap_or(AudioSetting::Custom),
            Self::Pulse => {
                let current = render_pipewire_pulse_wine_guard_conf();
                // Older bootstrap adds two literal spaces to the two keys.
                let installed = current.replace("\npulse.min.", "\n  pulse.min.");
                if raw == current || raw == installed {
                    AudioSetting::Pulse
                } else {
                    AudioSetting::Custom
                }
            }
            Self::Usb => usb_rules(raw)
                .map(|rules| AudioSetting::Usb(rules.len()))
                .unwrap_or(AudioSetting::Custom),
        }
    }
}

pub(crate) fn allowed_audio_content(id: &str, raw: Option<&str>) -> bool {
    [AudioTarget::Usb, AudioTarget::Pulse, AudioTarget::Echo]
        .into_iter()
        .find(|kind| kind.id() == id)
        .is_none_or(|kind| kind.classify(raw) != AudioSetting::Custom)
}

pub(super) fn literal_node(name: &str) -> bool {
    name.starts_with("alsa_output.")
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-+".contains(&b))
}

/// Literal targets from a previously generated file for disable/undo
/// previews. A legacy match is by ALSA card instead of node name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbRule {
    pub by_card: bool,
    pub name: String,
    pub headroom: u32,
    pub period: u32,
}

/// Both generations format each rule identically except for the match
/// clause. A leading '~' or '!' has match semantics in WirePlumber and must
/// never be treated as part of a literal name, even inside a quoted string.
pub(super) fn usb_rules(raw: &str) -> Option<Vec<UsbRule>> {
    let mut lines = raw.lines();
    let installer = match lines.next()? {
        "# Managed by NiriDesk Studio — Universal High-Rate USB Audio Headroom Guard" => false,
        "# Managed by NiriDesk Bootstrap — Universal High-Rate USB Audio Headroom Guard" => true,
        _ => return None,
    };
    let expect =
        |lines: &mut std::str::Lines<'_>, expected: &str| (lines.next()? == expected).then_some(());
    expect(
        &mut lines,
        "# Scales ALSA headroom proportionally for >= 96 kHz USB sinks (~10.67 ms cushion)",
    )?;
    expect(
        &mut lines,
        "# while leaving standard 48 kHz USB headsets untouched at native low latency.",
    )?;
    expect(&mut lines, "monitor.alsa.rules = [")?;
    let mut names = BTreeSet::new();
    let mut rules = Vec::new();
    loop {
        if names.len() >= 64 {
            return None;
        }
        expect(&mut lines, "  {")?;
        expect(&mut lines, "    matches = [")?;
        expect(&mut lines, "      {")?;
        let token = if installer {
            expect(&mut lines, "        media.class = \"Audio/Sink\"")?;
            expect(&mut lines, "        device.bus = \"usb\"")?;
            lines
                .next()?
                .strip_prefix("        alsa.long_card_name = ")?
        } else {
            lines.next()?.strip_prefix("        node.name = ")?
        };
        let name = serde_json::from_str::<String>(token).ok()?;
        if name.is_empty()
            || name.len() > 512
            || name.starts_with(['~', '!'])
            || name
                .chars()
                .any(|ch| ch.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(ch))
            || serde_json::to_string(&name).ok()? != token
            || (!installer && !literal_node(&name))
            || !names.insert(name.clone())
        {
            return None;
        }
        for expected in [
            "      }",
            "    ]",
            "    actions = {",
            "      update-props = {",
        ] {
            expect(&mut lines, expected)?;
        }
        let size = lines
            .next()?
            .strip_prefix("        api.alsa.period-size = ")?;
        let extra = lines.next()?.strip_prefix("        api.alsa.headroom = ")?;
        if !matches!(
            (size, extra),
            ("512", "1024") | ("1024", "2048") | ("2048", "4096") | ("4096", "8192")
        ) {
            return None;
        }
        rules.push(UsbRule {
            by_card: installer,
            name,
            headroom: extra.parse().ok()?,
            period: size.parse().ok()?,
        });
        expect(&mut lines, "      }")?;
        expect(&mut lines, "    }")?;
        match lines.next()? {
            "  }," => continue,
            "  }" => break,
            _ => return None,
        }
    }
    expect(&mut lines, "]")?;
    lines.next().is_none().then_some(rules)
}
