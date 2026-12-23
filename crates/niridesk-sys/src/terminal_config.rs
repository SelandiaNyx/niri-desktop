//! Universal Multi-Terminal Emulator & Shell Configuration Engine (`terminal_config`).
//!
//! - **What this file owns**:
//!   1. Dynamic terminal emulator discovery across `PATH` ([`TerminalKind`],
//!      [`InstalledTerminalInfo`]), active default resolution honoring
//!      `$XDG_STATE_HOME/niridesk/components.json` (`"terminal"`) -> `xdg-mime` -> first installed
//!      fallback, and shell/`starship` environment discovery (`/etc/shells`, `$SHELL`,
//!      `/etc/passwd`, `~/.config/starship.toml`).
//!   2. Structured, validated preferences ([`TerminalStudioPrefs`]) persisted atomically at
//!      `$XDG_STATE_HOME/niridesk/terminal-studio.json` (`0o600`).
//!   3. Fault-isolated, per-terminal override drop-in materialization (with backup in
//!      `config-backups/` before every mutation of an existing file):
//!      - **Alacritty** (`>= 0.13` TOML schema): `alacritty/niridesk-overrides.toml` plus lossless
//!        `[general] import = [...]` ordering so `~/.config/niri/theme/alacritty.toml` loads BEFORE
//!        `niridesk-overrides.toml` (user overrides win over theme defaults while preserving theme
//!        colors and any custom user imports).
//!      - **Foot**: `foot/niridesk-overrides.ini` plus lossless `include=...` under `[main]`.
//!      - **Kitty**: `kitty/niridesk-overrides.conf` plus lossless `include niridesk-overrides.conf`.
//!      - **Ghostty**: `ghostty/niridesk-overrides.conf` plus lossless
//!        `config-file = ?niridesk-overrides.conf`.
//!   4. Atomic default-terminal switching ([`set_default_terminal_emulator`]), detached test-window
//!      launch ([`launch_test_terminal`]), and clean per-terminal override reset
//!      ([`reset_terminal_overrides`]).
//! - **Explicitly does NOT touch**: Never writes `/etc`, never executes `pkexec`, never wipes
//!   unrelated user imports or tables in `alacritty.toml` / `foot.ini` / `kitty.conf` /
//!   `ghostty/config`, never removes unrelated keys in `components.json`, and never mutates live
//!   `$HOME` inside unit tests.
//! - **Fault-isolation & safety boundaries**: Uses [`crate::system_ops::atomic_write_file`] (symlink
//!   rejection, `sync_all`) and [`crate::system_ops::create_config_backup_bytes`] prior to
//!   overwriting existing config files; escapes TOML strings safely; clamps every numeric range;
//!   and removes Foot/Kitty `include` lines on reset so terminals never error on missing files.

use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::app_store_and_netsec::{parse_etc_passwd_for_uid, parse_etc_shells};
use crate::db::state_root_dir;
use crate::fs_safe::resolve_xdg_dir_private_fallback;
use crate::system_ops::{
    SystemOpsError, atomic_write_file, command_in_path, create_config_backup_bytes,
};

const MAX_CONFIG_FILE_BYTES: usize = 256 * 1024;
const TERMINAL_STUDIO_STATE_FILE: &str = "terminal-studio.json";
const COMPONENTS_STATE_FILE: &str = "components.json";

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

const KNOWN_SHELL_BASENAMES: &[&str] = &["fish", "zsh", "bash", "nu"];

// ============================================================================
// 1. Supported Terminal Emulators & Discovery Types
// ============================================================================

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
        if font.chars().any(char::is_control) {
            return Err(SystemOpsError::Validation(
                "terminal font family contains forbidden control characters".into(),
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

// ============================================================================
// 2. Shared Safe I/O Helpers
// ============================================================================

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }
    String::from_utf8(buf).ok()
}

fn write_file_with_backup(
    target: &Path,
    backups_root: &Path,
    spec_id: &str,
    new_content: &str,
    mode: u32,
) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to overwrite symlinked config file {}",
                target.display()
            )));
        }
        if meta.is_file() {
            let old_bytes = fs::read(target)?;
            if old_bytes == new_content.as_bytes() {
                return Ok(());
            }
            create_config_backup_bytes(backups_root, spec_id, &old_bytes)?;
        }
    }
    atomic_write_file(target, new_content.as_bytes(), mode)?;
    Ok(())
}

fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn format_f32_clean(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

// ============================================================================
// 3. Per-Terminal Override Renderers & Lossless Config Patchers
// ============================================================================

/// Render an isolated Alacritty `>= 0.13` TOML override file (`alacritty/niridesk-overrides.toml`).
pub fn render_alacritty_overrides_toml(
    prefs: &TerminalStudioPrefs,
) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    let decorations = match p.decorations {
        TerminalDecorations::None => "None",
        TerminalDecorations::Full => "Full",
    };
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "Beam",
        TerminalCursorShape::Block => "Block",
        TerminalCursorShape::Underline => "Underline",
    };
    let blinking = match p.cursor_blinking {
        TerminalCursorBlink::On => "On",
        TerminalCursorBlink::Off => "Off",
        TerminalCursorBlink::Always => "Always",
    };

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    out.push_str("# Edit safely via Studio -> Terminal or remove using Reset Overrides.\n\n");
    out.push_str("[general]\n");
    out.push_str("live_config_reload = true\n\n");

    out.push_str("[window]\n");
    out.push_str(&format!("opacity = {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!(
        "padding = {{ x = {}, y = {} }}\n",
        p.padding_x, p.padding_y
    ));
    out.push_str(&format!("dynamic_padding = {}\n", p.dynamic_padding));
    out.push_str(&format!("decorations = \"{decorations}\"\n\n"));

    out.push_str("[font]\n");
    out.push_str(&format!("size = {}\n", format_f32_clean(p.font_size_pt)));
    out.push_str(&format!("offset = {{ x = 0, y = {} }}\n", p.line_offset_y));
    if !p.font_family.is_empty() {
        let escaped = escape_toml_basic_string(&p.font_family);
        out.push_str(&format!("\n[font.normal]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.bold]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.italic]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.bold_italic]\nfamily = \"{escaped}\"\n"));
    }

    out.push_str("\n[cursor]\n");
    out.push_str(&format!(
        "style = {{ shape = \"{shape}\", blinking = \"{blinking}\" }}\n"
    ));
    out.push_str(&format!("unfocused_hollow = {}\n\n", p.unfocused_hollow));

    out.push_str("[scrolling]\n");
    out.push_str(&format!("history = {}\n\n", p.scrollback_lines));

    out.push_str("[selection]\n");
    out.push_str(&format!("save_to_clipboard = {}\n\n", p.copy_on_select));

    out.push_str("[bell]\n");
    out.push_str(&format!("duration = {}\n", p.visual_bell_ms));
    Ok(out)
}

fn parse_toml_string_array_items(array_body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut chars = array_body.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut val = String::new();
                let mut escaped = false;
                for c in chars.by_ref() {
                    if escaped {
                        let un = match c {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        };
                        val.push(un);
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    } else {
                        val.push(c);
                    }
                }
                if !val.is_empty() {
                    items.push(val);
                }
            }
            '\'' => {
                let mut val = String::new();
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    val.push(c);
                }
                if !val.is_empty() {
                    items.push(val);
                }
            }
            _ => {}
        }
    }

    items
}

fn format_toml_import_line(imports: &[String]) -> String {
    let quoted: Vec<String> = imports
        .iter()
        .map(|s| format!("\"{}\"", escape_toml_basic_string(s)))
        .collect();
    format!("import = [{}]", quoted.join(", "))
}

/// Losslessly patch `[general] import = [...]` in `alacritty.toml`, ensuring the NiriDesk theme
/// (when `follow_theme` is true) loads BEFORE `niridesk-overrides.toml` (when `include_overrides`
/// is true) while preserving every custom user import, comment, and unrelated TOML table.
pub fn patch_alacritty_toml_imports(
    existing: &str,
    follow_theme: bool,
    include_overrides: bool,
) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let mut out_lines: Vec<String> = Vec::new();
    let mut preserved_imports: Vec<String> = Vec::new();
    let mut in_general = false;
    let mut saw_general = false;
    let mut import_inserted_in_general = false;
    let mut i = 0;

    let is_managed_import = |s: &str| {
        s == ALACRITTY_THEME_IMPORT_STR
            || s == ALACRITTY_OVERRIDES_IMPORT_STR
            || s.ends_with("/niri/theme/alacritty.toml")
            || s.ends_with("/alacritty/niridesk-overrides.toml")
    };

    let build_final_imports = |user_imports: &[String]| -> Vec<String> {
        let mut final_list = Vec::new();
        for item in user_imports {
            if !final_list.contains(item) {
                final_list.push(item.clone());
            }
        }
        if follow_theme {
            final_list.push(ALACRITTY_THEME_IMPORT_STR.to_string());
        }
        if include_overrides {
            final_list.push(ALACRITTY_OVERRIDES_IMPORT_STR.to_string());
        }
        final_list
    };

    while i < lines.len() {
        let line = lines[i];
        let trimmed = strip_toml_inline_comment(line).trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_general && !import_inserted_in_general {
                let merged = build_final_imports(&preserved_imports);
                out_lines.push(format_toml_import_line(&merged));
                import_inserted_in_general = true;
            }
            let header = trimmed[1..trimmed.len() - 1].trim();
            in_general = header == "general";
            if in_general {
                saw_general = true;
            }
            out_lines.push(line.to_string());
            i += 1;
            continue;
        }

        if in_general
            && let Some((k_raw, v_raw)) = trimmed.split_once('=')
            && k_raw.trim() == "import"
            && v_raw.trim_start().starts_with('[')
        {
            // Collect single-line or multi-line TOML array until matching `]` outside quotes/comments.
            let mut body = strip_toml_inline_comment(v_raw).to_string();
            while !toml_array_has_closing_bracket(&body) && i + 1 < lines.len() {
                i += 1;
                body.push('\n');
                body.push_str(strip_toml_inline_comment(lines[i]));
            }
            let inner = body
                .split_once('[')
                .and_then(|(_, rest)| rest.rsplit_once(']'))
                .map_or("", |(mid, _)| mid);
            for item in parse_toml_string_array_items(inner) {
                if !is_managed_import(&item) && !preserved_imports.contains(&item) {
                    preserved_imports.push(item);
                }
            }
            // Placeholder replaced immediately after collecting so we keep position inside `[general]`.
            out_lines.push(String::from("__NIRIDESK_IMPORT_SLOT__"));
            import_inserted_in_general = true;
            i += 1;
            continue;
        }

        out_lines.push(line.to_string());
        i += 1;
    }

    let final_imports = build_final_imports(&preserved_imports);
    let import_line = format_toml_import_line(&final_imports);

    if let Some(slot) = out_lines
        .iter_mut()
        .find(|l| l.as_str() == "__NIRIDESK_IMPORT_SLOT__")
    {
        *slot = import_line;
    } else if saw_general && !import_inserted_in_general {
        out_lines.push(import_line);
    } else if !saw_general {
        let mut header = vec!["[general]".to_string(), import_line];
        if !out_lines.is_empty() {
            header.push(String::new());
        }
        header.extend(out_lines);
        out_lines = header;
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Strip an unquoted inline TOML `# ...` comment while preserving `#` inside quotes.
fn strip_toml_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

/// Return `true` when `body` contains a `]` outside single/double quotes.
fn toml_array_has_closing_bracket(body: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in body.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ']' => return true,
            _ => {}
        }
    }
    false
}

/// Render an isolated Foot INI override file (`foot/niridesk-overrides.ini`).
pub fn render_foot_overrides_ini(prefs: &TerminalStudioPrefs) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "beam",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink = match p.cursor_blinking {
        TerminalCursorBlink::Off => "no",
        TerminalCursorBlink::On | TerminalCursorBlink::Always => "yes",
    };
    let unfocused = if p.unfocused_hollow {
        "hollow"
    } else {
        "unchanged"
    };
    let csd = match p.decorations {
        TerminalDecorations::None => "none",
        TerminalDecorations::Full => "server",
    };
    let visual_bell = if p.visual_bell_ms > 0 { "yes" } else { "no" };
    let sel_target = if p.copy_on_select {
        "clipboard"
    } else {
        "primary"
    };

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n\n");
    out.push_str("[main]\n");
    let font_spec = if p.font_family.is_empty() {
        format!("monospace:size={}", format_f32_clean(p.font_size_pt))
    } else {
        format!(
            "{}:size={}",
            p.font_family,
            format_f32_clean(p.font_size_pt)
        )
    };
    out.push_str(&format!("font={font_spec}\n"));
    out.push_str(&format!("pad={}x{}\n", p.padding_x, p.padding_y));
    out.push_str(&format!("selection-target={sel_target}\n\n"));

    out.push_str("[colors]\n");
    out.push_str(&format!("alpha={}\n\n", format_f32_clean(p.opacity)));

    out.push_str("[scrollback]\n");
    out.push_str(&format!("lines={}\n\n", p.scrollback_lines));

    out.push_str("[cursor]\n");
    out.push_str(&format!("style={shape}\n"));
    out.push_str(&format!("blink={blink}\n"));
    out.push_str(&format!("unfocused-style={unfocused}\n\n"));

    out.push_str("[bell]\n");
    out.push_str(&format!("visual={visual_bell}\n\n"));

    out.push_str("[csd]\n");
    out.push_str(&format!("preferred={csd}\n"));
    Ok(out)
}

/// Losslessly insert or remove `include=<override_path>` under `[main]` in `foot.ini`.
pub fn patch_foot_ini_include(existing: &str, override_path: &str, include: bool) -> String {
    let target_line = format!("include={override_path}");
    let mut lines: Vec<String> = Vec::new();
    let mut in_main = false;
    let mut has_main = false;
    let mut saw_override = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_main && include && !saw_override {
                lines.push(target_line.clone());
                saw_override = true;
            }
            let section = trimmed[1..trimmed.len() - 1].trim();
            in_main = section == "main";
            if in_main {
                has_main = true;
            }
            lines.push(raw_line.to_string());
            continue;
        }
        if trimmed.starts_with("include=")
            && (trimmed == target_line || trimmed.ends_with("/foot/niridesk-overrides.ini"))
        {
            if include && in_main && !saw_override {
                lines.push(target_line.clone());
                saw_override = true;
            }
            continue;
        }
        lines.push(raw_line.to_string());
    }

    if include && !saw_override {
        if has_main {
            lines.push(target_line);
        } else {
            let mut prefix = vec!["[main]".to_string(), target_line];
            if !lines.is_empty() {
                prefix.push(String::new());
            }
            prefix.extend(lines);
            lines = prefix;
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Render an isolated Kitty config override file (`kitty/niridesk-overrides.conf`).
pub fn render_kitty_overrides_conf(prefs: &TerminalStudioPrefs) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "beam",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink_interval = match p.cursor_blinking {
        TerminalCursorBlink::Off => "0",
        TerminalCursorBlink::On | TerminalCursorBlink::Always => "0.5",
    };
    let hide_deco = match p.decorations {
        TerminalDecorations::None => "yes",
        TerminalDecorations::Full => "no",
    };
    let bell_sec = format_f32_clean(f32::from(p.visual_bell_ms) / 1000.0);

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    if !p.font_family.is_empty() {
        out.push_str(&format!("font_family {}\n", p.font_family));
    }
    out.push_str(&format!("font_size {}\n", format_f32_clean(p.font_size_pt)));
    if p.line_offset_y != 0 {
        out.push_str(&format!("modify_font cell_height {:+}px\n", p.line_offset_y));
    }
    out.push_str(&format!("background_opacity {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!(
        "window_padding_width {} {}\n",
        p.padding_y, p.padding_x
    ));
    out.push_str(&format!("cursor_shape {shape}\n"));
    out.push_str(&format!("cursor_blink_interval {blink_interval}\n"));
    out.push_str(&format!("scrollback_lines {}\n", p.scrollback_lines));
    out.push_str(&format!(
        "copy_on_select {}\n",
        if p.copy_on_select { "yes" } else { "no" }
    ));
    out.push_str(&format!("visual_bell_duration {bell_sec}\n"));
    out.push_str(&format!("hide_window_decorations {hide_deco}\n"));
    Ok(out)
}

/// Losslessly insert or remove `include niridesk-overrides.conf` inside `kitty.conf`.
pub fn patch_kitty_conf_include(existing: &str, include: bool) -> String {
    let directive = "include niridesk-overrides.conf";
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| l.trim() != directive)
        .map(ToOwned::to_owned)
        .collect();
    if include {
        lines.push(directive.to_string());
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Render an isolated Ghostty override file (`ghostty/niridesk-overrides.conf`).
pub fn render_ghostty_overrides_conf(
    prefs: &TerminalStudioPrefs,
) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "bar",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink = !matches!(p.cursor_blinking, TerminalCursorBlink::Off);
    let deco = matches!(p.decorations, TerminalDecorations::Full);
    // Ghostty expresses `scrollback-limit` in bytes; approximate ~100 bytes per line.
    let scrollback_bytes = u64::from(p.scrollback_lines) * 100;

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    if !p.font_family.is_empty() {
        out.push_str(&format!("font-family = {}\n", p.font_family));
    }
    out.push_str(&format!("font-size = {}\n", format_f32_clean(p.font_size_pt)));
    if p.line_offset_y != 0 {
        out.push_str(&format!("adjust-cell-height = {}\n", p.line_offset_y));
    }
    out.push_str(&format!("background-opacity = {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!("window-padding-x = {}\n", p.padding_x));
    out.push_str(&format!("window-padding-y = {}\n", p.padding_y));
    out.push_str(&format!("window-decoration = {deco}\n"));
    out.push_str(&format!("cursor-style = {shape}\n"));
    out.push_str(&format!("cursor-style-blink = {blink}\n"));
    out.push_str(&format!("scrollback-limit = {scrollback_bytes}\n"));
    out.push_str(&format!(
        "copy-on-select = {}\n",
        if p.copy_on_select { "clipboard" } else { "false" }
    ));
    Ok(out)
}

/// Losslessly insert or remove `config-file = ?niridesk-overrides.conf` inside `ghostty/config`.
pub fn patch_ghostty_config_include(existing: &str, include: bool) -> String {
    let directive = "config-file = ?niridesk-overrides.conf";
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim();
            t != directive && t != "config-file=?niridesk-overrides.conf"
        })
        .map(ToOwned::to_owned)
        .collect();
    if include {
        lines.push(directive.to_string());
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

// ============================================================================
// 4. State Persistence, Discovery & Default Terminal Management
// ============================================================================

/// Load persisted [`TerminalStudioPrefs`] from `state_root/terminal-studio.json`, returning defaults
/// cleanly if absent or malformed.
pub fn load_terminal_studio_prefs_in(state_root: &Path) -> TerminalStudioPrefs {
    let path = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)
        .and_then(|raw| serde_json::from_str::<TerminalStudioPrefs>(&raw).ok())
        .and_then(|p| p.sanitized().ok())
        .unwrap_or_default()
}

/// Load persisted [`TerminalStudioPrefs`] from `$XDG_STATE_HOME/niridesk/terminal-studio.json`.
pub fn load_terminal_studio_prefs() -> TerminalStudioPrefs {
    load_terminal_studio_prefs_in(&state_root_dir())
}

fn read_components_terminal_pref(state_root: &Path) -> Option<String> {
    let path = state_root.join(COMPONENTS_STATE_FILE);
    let raw = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("terminal")?
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn query_xdg_default_terminal() -> Option<String> {
    if !command_in_path("xdg-mime") {
        return None;
    }
    let out = std::process::Command::new("xdg-mime")
        .args(["query", "default", "x-scheme-handler/terminal"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

fn resolve_current_login_shell() -> Option<String> {
    if let Some(shell) = env::var_os("SHELL")
        .and_then(|s| s.into_string().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(shell);
    }
    // SAFETY: `libc::geteuid()` is a thread-safe, infallible POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    let passwd_raw = fs::read_to_string("/etc/passwd").ok()?;
    parse_etc_passwd_for_uid(&passwd_raw, euid).map(|(_user, _real_name, shell)| shell)
}

fn discover_installed_shells_from(etc_shells_raw: &str) -> Vec<String> {
    let all = parse_etc_shells(etc_shells_raw);
    let mut matched = Vec::new();
    for shell_path in all {
        let base = Path::new(&shell_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if KNOWN_SHELL_BASENAMES.contains(&base) && !matched.contains(&shell_path) {
            matched.push(shell_path);
        }
    }
    matched
}

/// Probe installed terminals, active default, saved preferences, shells, and Starship inside
/// explicit filesystem roots (100% unit-testable).
pub fn probe_terminal_studio_state_in(
    config_root: &Path,
    state_root: &Path,
    etc_shells_path: &Path,
) -> TerminalStudioState {
    let prefs = load_terminal_studio_prefs_in(state_root);
    let comp_pref = read_components_terminal_pref(state_root);
    let xdg_pref = comp_pref.is_none().then(query_xdg_default_terminal).flatten();

    let mut terminals = Vec::with_capacity(TerminalKind::ALL.len());
    for kind in TerminalKind::ALL {
        let installed = command_in_path(kind.binary_name());
        let config_path = kind.config_rel_path().map(|rel| config_root.join(rel));
        let override_path = kind.override_rel_path().map(|rel| config_root.join(rel));
        let override_active = override_path.as_ref().is_some_and(|p| p.is_file());
        terminals.push(InstalledTerminalInfo {
            kind,
            binary: kind.binary_name().to_string(),
            display_name: kind.display_name().to_string(),
            installed,
            is_default: false,
            supports_overrides: kind.supports_overrides(),
            supports_live_reload: kind.supports_live_reload(),
            config_path,
            override_path,
            override_active,
        });
    }

    let raw_default = comp_pref.or(xdg_pref);
    let mut active_default = raw_default
        .as_deref()
        .and_then(TerminalKind::from_identifier);
    if active_default.is_none() {
        active_default = terminals.iter().find(|t| t.installed).map(|t| t.kind);
    }
    if let Some(def) = active_default {
        for item in &mut terminals {
            item.is_default = item.kind == def;
        }
    }

    let installed_shells = read_bounded_utf8(etc_shells_path, MAX_CONFIG_FILE_BYTES)
        .as_deref()
        .map(discover_installed_shells_from)
        .unwrap_or_default();

    let starship_config_path = config_root.join("starship.toml");
    let starship_config_exists = starship_config_path.is_file();

    TerminalStudioState {
        terminals,
        active_default,
        active_default_raw: raw_default,
        prefs,
        installed_shells,
        current_shell: resolve_current_login_shell(),
        starship_installed: command_in_path("starship"),
        starship_config_exists,
        starship_config_path,
    }
}

/// Probe the live terminal & shell studio state for the current user session.
pub fn probe_terminal_studio_state() -> TerminalStudioState {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    probe_terminal_studio_state_in(&config_root, &state_root_dir(), Path::new("/etc/shells"))
}

/// Atomically persist `prefs` into `state_root/terminal-studio.json` and materialize isolated
/// overrides for each terminal in `targets`.
pub fn apply_terminal_studio_prefs_in(
    config_root: &Path,
    state_root: &Path,
    backups_root: &Path,
    prefs: &TerminalStudioPrefs,
    targets: &[TerminalKind],
) -> Result<TerminalApplyOutcome, SystemOpsError> {
    let clean = prefs.sanitized()?;
    let state_file_path = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    let state_json = serde_json::to_string_pretty(&clean)?;
    atomic_write_file(&state_file_path, state_json.as_bytes(), 0o600)?;

    let mut applied = Vec::new();
    for &kind in targets {
        if !kind.supports_overrides() {
            continue;
        }
        match kind {
            TerminalKind::Alacritty => {
                let ov_path = config_root.join(ALACRITTY_OVERRIDES_REL);
                let ov_toml = render_alacritty_overrides_toml(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "alacritty.overrides", &ov_toml, 0o644)?;

                let main_path = config_root.join("alacritty/alacritty.toml");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_alacritty_toml_imports(&existing, clean.follow_niridesk_theme, true);
                write_file_with_backup(&main_path, backups_root, "alacritty.toml", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Foot => {
                let ov_path = config_root.join(FOOT_OVERRIDES_REL);
                let ov_ini = render_foot_overrides_ini(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "foot.overrides", &ov_ini, 0o644)?;

                let main_path = config_root.join("foot/foot.ini");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let ov_path_str = ov_path.to_string_lossy().into_owned();
                let patched = patch_foot_ini_include(&existing, &ov_path_str, true);
                write_file_with_backup(&main_path, backups_root, "foot.ini", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Kitty => {
                let ov_path = config_root.join(KITTY_OVERRIDES_REL);
                let ov_conf = render_kitty_overrides_conf(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "kitty.overrides", &ov_conf, 0o644)?;

                let main_path = config_root.join("kitty/kitty.conf");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_kitty_conf_include(&existing, true);
                write_file_with_backup(&main_path, backups_root, "kitty.conf", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::Ghostty => {
                let ov_path = config_root.join(GHOSTTY_OVERRIDES_REL);
                let ov_conf = render_ghostty_overrides_conf(&clean)?;
                write_file_with_backup(&ov_path, backups_root, "ghostty.overrides", &ov_conf, 0o644)?;

                let main_path = config_root.join("ghostty/config");
                let existing = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
                let patched = patch_ghostty_config_include(&existing, true);
                write_file_with_backup(&main_path, backups_root, "ghostty.config", &patched, 0o644)?;
                applied.push(kind);
            }
            TerminalKind::WezTerm | TerminalKind::Konsole | TerminalKind::GnomeTerminal => {}
        }
    }

    Ok(TerminalApplyOutcome {
        applied_terminals: applied,
        state_file_path,
    })
}

/// Persist `prefs` and materialize isolated overrides for every installed override-capable terminal.
pub fn apply_terminal_studio_prefs(
    prefs: &TerminalStudioPrefs,
) -> Result<TerminalApplyOutcome, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    let targets: Vec<TerminalKind> = TerminalKind::ALL
        .into_iter()
        .filter(|k| k.supports_overrides() && command_in_path(k.binary_name()))
        .collect();
    apply_terminal_studio_prefs_in(&config_root, &state_root, &backups_root, prefs, &targets)
}

/// Atomically update `"terminal"` inside `state_root/components.json` while preserving all other
/// component keys (so `niridesk-ctl launch terminal` / `Mod+Return` switches immediately).
pub fn set_default_terminal_emulator_in(
    state_root: &Path,
    backups_root: &Path,
    kind: TerminalKind,
) -> Result<(), SystemOpsError> {
    let path = state_root.join(COMPONENTS_STATE_FILE);
    let mut obj: Map<String, Value> = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES)
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    obj.insert(
        "terminal".to_string(),
        Value::String(kind.binary_name().to_string()),
    );
    let serialized = serde_json::to_string_pretty(&Value::Object(obj))?;
    write_file_with_backup(&path, backups_root, "niridesk.components", &serialized, 0o600)
}

/// Set the default terminal emulator in `$XDG_STATE_HOME/niridesk/components.json`.
pub fn set_default_terminal_emulator(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    set_default_terminal_emulator_in(&state_root, &backups_root, kind)
}

/// Remove the isolated override drop-in for `kind` (backing it up first), cleanly remove its
/// managed include directive from the terminal's main config file while preserving existing
/// theme import preference and user lines, and reset persisted `terminal-studio.json` prefs.
pub fn reset_terminal_overrides_in(
    config_root: &Path,
    state_root: &Path,
    backups_root: &Path,
    kind: TerminalKind,
) -> Result<(), SystemOpsError> {
    if !kind.supports_overrides() {
        return Ok(());
    }
    let state_file = state_root.join(TERMINAL_STUDIO_STATE_FILE);
    let prev_follow_theme = load_terminal_studio_prefs_in(state_root).follow_niridesk_theme;
    if let Ok(meta) = fs::symlink_metadata(&state_file)
        && !meta.file_type().is_symlink()
        && meta.is_file()
    {
        let old_bytes = fs::read(&state_file)?;
        create_config_backup_bytes(backups_root, "terminal-studio.reset", &old_bytes)?;
        let defaults = TerminalStudioPrefs {
            follow_niridesk_theme: prev_follow_theme,
            ..TerminalStudioPrefs::default()
        };
        let json = serde_json::to_string_pretty(&defaults)?;
        atomic_write_file(&state_file, json.as_bytes(), 0o600)?;
    }
    if let Some(ov_rel) = kind.override_rel_path() {
        let ov_path = config_root.join(ov_rel);
        if let Ok(meta) = fs::symlink_metadata(&ov_path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            let old_bytes = fs::read(&ov_path)?;
            create_config_backup_bytes(
                backups_root,
                &format!("{}.overrides.reset", kind.binary_name()),
                &old_bytes,
            )?;
            fs::remove_file(&ov_path)?;
        }
    }

    match kind {
        TerminalKind::Alacritty => {
            let main_path = config_root.join("alacritty/alacritty.toml");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let keep_theme = prev_follow_theme || existing.contains("niri/theme/alacritty.toml");
                let patched = patch_alacritty_toml_imports(&existing, keep_theme, false);
                write_file_with_backup(&main_path, backups_root, "alacritty.toml", &patched, 0o644)?;
            }
        }
        TerminalKind::Foot => {
            let main_path = config_root.join("foot/foot.ini");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let ov_str = config_root
                    .join(FOOT_OVERRIDES_REL)
                    .to_string_lossy()
                    .into_owned();
                let patched = patch_foot_ini_include(&existing, &ov_str, false);
                write_file_with_backup(&main_path, backups_root, "foot.ini", &patched, 0o644)?;
            }
        }
        TerminalKind::Kitty => {
            let main_path = config_root.join("kitty/kitty.conf");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let patched = patch_kitty_conf_include(&existing, false);
                write_file_with_backup(&main_path, backups_root, "kitty.conf", &patched, 0o644)?;
            }
        }
        TerminalKind::Ghostty => {
            let main_path = config_root.join("ghostty/config");
            if let Some(existing) = read_bounded_utf8(&main_path, MAX_CONFIG_FILE_BYTES) {
                let patched = patch_ghostty_config_include(&existing, false);
                write_file_with_backup(&main_path, backups_root, "ghostty.config", &patched, 0o644)?;
            }
        }
        TerminalKind::WezTerm | TerminalKind::Konsole | TerminalKind::GnomeTerminal => {}
    }
    Ok(())
}

/// Reset NiriDesk overrides for `kind` under `$XDG_CONFIG_HOME` with backup.
pub fn reset_terminal_overrides(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let state_root = state_root_dir();
    let backups_root = state_root.join("config-backups");
    reset_terminal_overrides_in(&config_root, &state_root, &backups_root, kind)
}

/// Spawn a detached test window for `kind` in its own POSIX session.
pub fn launch_test_terminal(kind: TerminalKind) -> Result<(), SystemOpsError> {
    let bin = kind.binary_name();
    if !command_in_path(bin) {
        return Err(SystemOpsError::CommandFailed(format!(
            "terminal emulator '{bin}' is not installed"
        )));
    }
    let mut cmd = std::process::Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` runs post-fork pre-exec and invokes only async-signal-safe `libc::setsid()`.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;

    #[test]
    fn alacritty_import_patcher_orders_theme_before_overrides_and_keeps_custom_imports() {
        let existing = "# User comment\n[general]\nimport = [\n    \"~/.config/alacritty/custom.toml\",\n    \"~/.config/alacritty/niridesk-overrides.toml\",\n    \"~/.config/niri/theme/alacritty.toml\"\n]\n\n[env]\nTERM = \"xterm-256color\"\n";
        let out = patch_alacritty_toml_imports(existing, true, true);
        let custom_pos = out.find("custom.toml").unwrap();
        let theme_pos = out.find("niri/theme/alacritty.toml").unwrap();
        let ov_pos = out.find("niridesk-overrides.toml").unwrap();
        assert!(custom_pos < theme_pos);
        assert!(theme_pos < ov_pos);
        assert!(out.contains("[env]\nTERM = \"xterm-256color\""));
        assert!(out.contains("# User comment"));

        let theme_off = patch_alacritty_toml_imports(&out, false, true);
        assert!(!theme_off.contains("niri/theme/alacritty.toml"));
        assert!(theme_off.contains("niridesk-overrides.toml"));
        assert!(theme_off.contains("custom.toml"));
    }

    #[test]
    fn alacritty_overrides_escapes_font_family_and_clamps_ranges() {
        let prefs = TerminalStudioPrefs {
            font_family: "My \"Quoted\" \\ Font".into(),
            font_size_pt: 99.0,
            opacity: 0.10,
            padding_x: 100,
            padding_y: 12,
            scrollback_lines: 10,
            cursor_shape: TerminalCursorShape::Block,
            cursor_blinking: TerminalCursorBlink::Always,
            decorations: TerminalDecorations::Full,
            ..Default::default()
        };
        let toml = render_alacritty_overrides_toml(&prefs).unwrap();
        assert!(toml.contains("live_config_reload = true"));
        assert!(toml.contains("family = \"My \\\"Quoted\\\" \\\\ Font\""));
        assert!(toml.contains("size = 28\n"));
        assert!(toml.contains("opacity = 0.4\n"));
        assert!(toml.contains("padding = { x = 32, y = 12 }"));
        assert!(toml.contains("history = 500\n"));
        assert!(toml.contains("shape = \"Block\", blinking = \"Always\""));
        assert!(toml.contains("decorations = \"Full\""));
    }

    #[test]
    fn foot_kitty_and_ghostty_include_patchers_are_lossless_and_reversible() {
        let foot_in = "[main]\nfont=monospace:size=10\n\n[colors]\nbackground=101014\n";
        let foot_on = patch_foot_ini_include(foot_in, "/tmp/foot/niridesk-overrides.ini", true);
        assert!(foot_on.contains("include=/tmp/foot/niridesk-overrides.ini"));
        assert!(foot_on.find("include=").unwrap() < foot_on.find("[colors]").unwrap());
        let foot_off = patch_foot_ini_include(&foot_on, "/tmp/foot/niridesk-overrides.ini", false);
        assert!(!foot_off.contains("include="));
        assert!(foot_off.contains("background=101014"));

        let kitty_in = "enable_audio_bell no\n";
        let kitty_on = patch_kitty_conf_include(kitty_in, true);
        assert!(kitty_on.contains("include niridesk-overrides.conf"));
        assert!(kitty_on.contains("enable_audio_bell no"));
        let kitty_off = patch_kitty_conf_include(&kitty_on, false);
        assert!(!kitty_off.contains("niridesk-overrides.conf"));

        let ghostty_in = "shell-integration = fish\n";
        let ghostty_on = patch_ghostty_config_include(ghostty_in, true);
        assert!(ghostty_on.contains("config-file = ?niridesk-overrides.conf"));
        assert!(ghostty_on.contains("shell-integration = fish"));
        let ghostty_off = patch_ghostty_config_include(&ghostty_on, false);
        assert!(!ghostty_off.contains("niridesk-overrides.conf"));
    }

    #[test]
    fn apply_reset_and_components_json_preserve_unrelated_keys() {
        let stage = create_unique_stage_dir("term-studio").unwrap();
        let cfg = stage.0.join("config");
        let state = stage.0.join("state");
        let bak = stage.0.join("backups");
        let etc_shells = stage.0.join("shells");
        fs::create_dir_all(cfg.join("alacritty")).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::write(
            &etc_shells,
            "/bin/sh\n/bin/bash\n/usr/bin/fish\n/usr/bin/zsh\n",
        )
        .unwrap();
        fs::write(
            state.join("components.json"),
            "{\n  \"browser\": \"firefox\",\n  \"terminal\": \"kitty\"\n}\n",
        )
        .unwrap();
        fs::write(
            cfg.join("alacritty/alacritty.toml"),
            "[general]\nimport = [\"~/.config/niri/theme/alacritty.toml\"]\n",
        )
        .unwrap();

        set_default_terminal_emulator_in(&state, &bak, TerminalKind::Alacritty).unwrap();
        let comp_raw: Value =
            serde_json::from_str(&fs::read_to_string(state.join("components.json")).unwrap())
                .unwrap();
        assert_eq!(comp_raw["browser"], "firefox");
        assert_eq!(comp_raw["terminal"], "alacritty");

        let prefs = TerminalStudioPrefs {
            font_size_pt: 13.0,
            opacity: 0.90,
            ..Default::default()
        };
        let outcome = apply_terminal_studio_prefs_in(
            &cfg,
            &state,
            &bak,
            &prefs,
            &[
                TerminalKind::Alacritty,
                TerminalKind::Foot,
                TerminalKind::Kitty,
                TerminalKind::Ghostty,
            ],
        )
        .unwrap();
        assert_eq!(outcome.applied_terminals.len(), 4);
        assert!(cfg.join(ALACRITTY_OVERRIDES_REL).is_file());
        assert!(cfg.join(FOOT_OVERRIDES_REL).is_file());
        assert!(cfg.join(KITTY_OVERRIDES_REL).is_file());
        assert!(cfg.join(GHOSTTY_OVERRIDES_REL).is_file());
        assert!(bak.join("alacritty_toml").is_dir());

        let probed = probe_terminal_studio_state_in(&cfg, &state, &etc_shells);
        assert_eq!(probed.active_default, Some(TerminalKind::Alacritty));
        assert_eq!(probed.prefs.font_size_pt, 13.0);
        assert!(probed.installed_shells.iter().any(|s| s.ends_with("/fish")));
        assert!(probed.installed_shells.iter().any(|s| s.ends_with("/bash")));

        reset_terminal_overrides_in(&cfg, &state, &bak, TerminalKind::Alacritty).unwrap();
        let after_reset = load_terminal_studio_prefs_in(&state);
        assert_eq!(after_reset.font_size_pt, TerminalStudioPrefs::default().font_size_pt);
        assert!(!cfg.join(ALACRITTY_OVERRIDES_REL).exists());
        let alacritty_after = fs::read_to_string(cfg.join("alacritty/alacritty.toml")).unwrap();
        assert!(alacritty_after.contains("niri/theme/alacritty.toml"));
        assert!(!alacritty_after.contains("niridesk-overrides.toml"));

        reset_terminal_overrides_in(&cfg, &state, &bak, TerminalKind::Foot).unwrap();
        let foot_after = fs::read_to_string(cfg.join("foot/foot.ini")).unwrap();
        assert!(!foot_after.contains("include="));
    }

    #[test]
    fn validation_rejects_control_characters_in_font_family() {
        let bad = TerminalStudioPrefs {
            font_family: "Hack\nInjected=1".into(),
            ..Default::default()
        };
        assert!(render_alacritty_overrides_toml(&bad).is_err());
    }
}
