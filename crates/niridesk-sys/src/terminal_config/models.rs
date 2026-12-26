//! Constants, terminal emulator taxonomy, and validated preference models for `terminal_config`.
//!
//! - **What this file owns**: Path/size constants, `TerminalKind`, `InstalledTerminalInfo`,
//!   `TerminalCursorShape`, `TerminalCursorBlink`, `TerminalDecorations`, `TerminalStudioPrefs`,
//!   `TerminalStudioState`, and `TerminalApplyOutcome`.
//! - **Explicitly does NOT touch**: Config file rendering (`alacritty_codec`, `other_codecs`)
//!   or disk/process I/O (`state_and_ops`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

/// Canonical 17 Unicode Bidi override/isolate marks and invisible zero-width format characters.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip ASCII/Unicode control chars and the canonical 17 Unicode Bidi/format chars, then trim.
pub(super) fn sanitize_terminal_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_format_char(c))
        .collect::<String>()
        .trim()
        .to_string()
}

pub(super) const MAX_CONFIG_FILE_BYTES: usize = 256 * 1024;
pub(super) const TERMINAL_STUDIO_STATE_FILE: &str = "terminal-studio.json";
pub(super) const COMPONENTS_STATE_FILE: &str = "components.json";

/// Canonical NiriDesk theme import path for Alacritty (`follow_niridesk_theme == true`).
pub const ALACRITTY_THEME_IMPORT_STR: &str = "~/.config/niri/theme/alacritty.toml";
/// Canonical NiriDesk overrides import path for Alacritty (loaded AFTER theme so overrides win).
pub const ALACRITTY_OVERRIDES_IMPORT_STR: &str = "~/.config/alacritty/niridesk-overrides.toml";
/// Relative filename of the isolated override drop-in for Alacritty.
pub const ALACRITTY_OVERRIDES_REL: &str = "alacritty/niridesk-overrides.toml";
/// Relative filename of the isolated override drop-in for Foot.
pub const FOOT_OVERRIDES_REL: &str = "foot/niridesk-overrides.ini";
/// Relative filename of the isolated override drop-in for Kitty.
pub const KITTY_OVERRIDES_REL: &str = "kitty/niridesk-overrides.conf";
/// Relative filename of the isolated override drop-in for Ghostty.
pub const GHOSTTY_OVERRIDES_REL: &str = "ghostty/niridesk-overrides.conf";

pub(super) const KNOWN_SHELL_BASENAMES: &[&str] = &["fish", "zsh", "bash", "nu"];

/// Supported Wayland/Arch terminal emulators discovered dynamically via `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalKind {
    Alacritty,
    Foot,
    Kitty,
    Ghostty,
    WezTerm,
    Konsole,
    GnomeTerminal,
}

impl TerminalKind {
    pub const ALL: [Self; 7] = [
        Self::Alacritty,
        Self::Foot,
        Self::Kitty,
        Self::Ghostty,
        Self::WezTerm,
        Self::Konsole,
        Self::GnomeTerminal,
    ];

    /// Primary executable name searched in `PATH` and written into `components.json`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Alacritty => "alacritty",
            Self::Foot => "foot",
            Self::Kitty => "kitty",
            Self::Ghostty => "ghostty",
            Self::WezTerm => "wezterm",
            Self::Konsole => "konsole",
            Self::GnomeTerminal => "gnome-terminal",
        }
    }

    /// Concise human-readable name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Alacritty => "Alacritty",
            Self::Foot => "Foot",
            Self::Kitty => "Kitty",
            Self::Ghostty => "Ghostty",
            Self::WezTerm => "WezTerm",
            Self::Konsole => "Konsole",
            Self::GnomeTerminal => "GNOME Terminal",
        }
    }

    /// Whether NiriDesk materializes an isolated override drop-in file for this terminal.
    pub const fn supports_overrides(self) -> bool {
        matches!(self, Self::Alacritty | Self::Foot | Self::Kitty | Self::Ghostty)
    }

    /// Whether this terminal hot-reloads configuration changes without opening a new window.
    pub const fn supports_live_reload(self) -> bool {
        matches!(self, Self::Alacritty | Self::Kitty | Self::Ghostty)
    }

    /// Parse a binary name, slug, or `.desktop` stem into [`TerminalKind`].
    pub fn from_identifier(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase();
        let stem = norm.strip_suffix(".desktop").unwrap_or(&norm);
        let base = Path::new(stem)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(stem);
        match base {
            "alacritty" | "org.alacritty" => Some(Self::Alacritty),
            "foot" | "footclient" => Some(Self::Foot),
            "kitty" => Some(Self::Kitty),
            "ghostty" | "com.mitchellh.ghostty" => Some(Self::Ghostty),
            "wezterm" | "org.wezfurlong.wezterm" => Some(Self::WezTerm),
            "konsole" | "org.kde.konsole" => Some(Self::Konsole),
            "gnome-terminal" | "gnome_terminal" | "org.gnome.terminal" => Some(Self::GnomeTerminal),
            _ => None,
        }
    }

    /// Main user config path relative to `$XDG_CONFIG_HOME`, if override-managed.
    pub const fn config_rel_path(self) -> Option<&'static str> {
        match self {
            Self::Alacritty => Some("alacritty/alacritty.toml"),
            Self::Foot => Some("foot/foot.ini"),
            Self::Kitty => Some("kitty/kitty.conf"),
            Self::Ghostty => Some("ghostty/config"),
            Self::WezTerm => Some("wezterm/wezterm.lua"),
            Self::Konsole | Self::GnomeTerminal => None,
        }
    }

    /// Isolated NiriDesk override drop-in path relative to `$XDG_CONFIG_HOME`, if supported.
    pub const fn override_rel_path(self) -> Option<&'static str> {
        match self {
            Self::Alacritty => Some(ALACRITTY_OVERRIDES_REL),
            Self::Foot => Some(FOOT_OVERRIDES_REL),
            Self::Kitty => Some(KITTY_OVERRIDES_REL),
            Self::Ghostty => Some(GHOSTTY_OVERRIDES_REL),
            Self::WezTerm | Self::Konsole | Self::GnomeTerminal => None,
        }
    }
}

/// Discovery metadata for one supported terminal emulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledTerminalInfo {
    pub kind: TerminalKind,
    pub binary: String,
    pub display_name: String,
    pub installed: bool,
    pub is_default: bool,
    pub supports_overrides: bool,
    pub supports_live_reload: bool,
    pub config_path: Option<PathBuf>,
    pub override_path: Option<PathBuf>,
    pub override_active: bool,
}

/// Cursor glyph shape.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalCursorShape {
    #[default]
    Beam,
    Block,
    Underline,
}

/// Cursor blinking policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalCursorBlink {
    #[default]
    On,
    Off,
    Always,
}

/// Window decoration policy (default `None` for clean tiling on Wayland/Niri).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalDecorations {
    #[default]
    None,
    Full,
}

/// Structured terminal appearance & UX preferences shared across managed terminals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalStudioPrefs {
    pub follow_niridesk_theme: bool,
    pub font_family: String,
    pub font_size_pt: f32,
    pub line_offset_y: i8,
    pub opacity: f32,
    pub padding_x: u16,
    pub padding_y: u16,
    pub dynamic_padding: bool,
    pub cursor_shape: TerminalCursorShape,
    pub cursor_blinking: TerminalCursorBlink,
    pub unfocused_hollow: bool,
    pub scrollback_lines: u32,
    pub copy_on_select: bool,
    pub visual_bell_ms: u16,
    pub decorations: TerminalDecorations,
}

impl Default for TerminalStudioPrefs {
    fn default() -> Self {
        Self {
            follow_niridesk_theme: true,
            font_family: String::new(),
            font_size_pt: 11.5,
            line_offset_y: 2,
            opacity: 0.94,
            padding_x: 12,
            padding_y: 8,
            dynamic_padding: true,
            cursor_shape: TerminalCursorShape::Beam,
            cursor_blinking: TerminalCursorBlink::On,
            unfocused_hollow: true,
            scrollback_lines: 10_000,
            copy_on_select: false,
            visual_bell_ms: 0,
            decorations: TerminalDecorations::None,
        }
    }
}

impl TerminalStudioPrefs {
    /// Validate and clamp every numeric field into supported safe bounds.
    pub fn sanitized(&self) -> Result<Self, SystemOpsError> {
        let font = self.font_family.trim();
        if font.len() > 160 {
            return Err(SystemOpsError::Validation(
                "terminal font family exceeds 160 bytes".into(),
            ));
        }
        if font
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
        {
            return Err(SystemOpsError::Validation(
                "terminal font family contains forbidden control or Bidi characters".into(),
            ));
        }
        let font_size = if self.font_size_pt.is_finite() {
            self.font_size_pt.clamp(8.0, 28.0)
        } else {
            11.5
        };
        let opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.40, 1.00)
        } else {
            0.94
        };
        Ok(Self {
            follow_niridesk_theme: self.follow_niridesk_theme,
            font_family: font.to_string(),
            font_size_pt: (font_size * 100.0).round() / 100.0,
            line_offset_y: self.line_offset_y.clamp(-4, 12),
            opacity: (opacity * 100.0).round() / 100.0,
            padding_x: self.padding_x.clamp(0, 32),
            padding_y: self.padding_y.clamp(0, 32),
            dynamic_padding: self.dynamic_padding,
            cursor_shape: self.cursor_shape,
            cursor_blinking: self.cursor_blinking,
            unfocused_hollow: self.unfocused_hollow,
            scrollback_lines: self.scrollback_lines.clamp(500, 100_000),
            copy_on_select: self.copy_on_select,
            visual_bell_ms: self.visual_bell_ms.clamp(0, 500),
            decorations: self.decorations,
        })
    }
}

/// Complete read-only snapshot of terminals, default launcher target, prefs, and shells.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalStudioState {
    pub terminals: Vec<InstalledTerminalInfo>,
    pub active_default: Option<TerminalKind>,
    pub active_default_raw: Option<String>,
    pub prefs: TerminalStudioPrefs,
    pub installed_shells: Vec<String>,
    pub current_shell: Option<String>,
    pub starship_installed: bool,
    pub starship_config_exists: bool,
    pub starship_config_path: PathBuf,
}

/// Outcome returned after materializing terminal preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalApplyOutcome {
    pub applied_terminals: Vec<TerminalKind>,
    pub state_file_path: PathBuf,
}
