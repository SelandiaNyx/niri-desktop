//! Strict single-language UI localization (`UiLocale::ZhCn` / `UiLocale::EnUs`) and copy validator.
//!
//! Provides `IntoUiLocale`, `tr` / `tr_str` / `tr_const` selectors, POSIX env fallback
//! (`LC_ALL`, `LC_MESSAGES`, `LANG`), CJK detection, and `validate_single_language_copy`
//! (`CopyViolation`) enforcing zero CJK in `en_US` and zero unallowlisted Latin/bilingual mixing in `zh_CN`.
//! Does NOT own domain UI string tables (`niridesk-studio::i18n_helpers`, shell/greeter copy)
//! or IPC wire definitions (`niridesk-ipc`).

use std::env;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Strict single-language UI locale (`zh_CN` pure Chinese vs `en_US` pure English).
///
/// Implements `AsRef<str>` returning `"zh_CN"` / `"en_US"`, enabling zero-boilerplate
/// interoperability with `niridesk_ipc::UiLocale` via [`IntoUiLocale`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiLocale {
    #[default]
    #[serde(rename = "zh_CN", alias = "zh_cn", alias = "zh", alias = "ZhCn")]
    ZhCn,
    #[serde(rename = "en_US", alias = "en_us", alias = "en", alias = "EnUs")]
    EnUs,
}

impl UiLocale {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::EnUs];

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh_CN",
            Self::EnUs => "en_US",
        }
    }

    pub fn try_from_code(code: &str) -> Option<Self> {
        let trimmed = code.trim();
        let base = trimmed
            .split(['.', '@'])
            .next()
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        match base.as_str() {
            "zh" | "zh_cn" | "zh-cn" | "zh_hans" | "zh-hans" | "chinese" => Some(Self::ZhCn),
            "en" | "en_us" | "en-us" | "en_gb" | "en-gb" | "c" | "posix" | "english" => {
                Some(Self::EnUs)
            }
            _ if base.starts_with("zh_") || base.starts_with("zh-") => Some(Self::ZhCn),
            _ if base.starts_with("en_") || base.starts_with("en-") => Some(Self::EnUs),
            _ => None,
        }
    }

    pub fn from_env() -> Self {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(val) = env::var_os(key) {
                let text = val.to_string_lossy();
                if !text.trim().is_empty()
                    && let Some(parsed) = Self::try_from_code(&text)
                {
                    return parsed;
                }
            }
        }
        Self::ZhCn
    }

    pub fn from_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
            return Self::from_env();
        }
        Self::try_from_code(trimmed).unwrap_or(Self::ZhCn)
    }

    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }

    pub const fn is_en(self) -> bool {
        matches!(self, Self::EnUs)
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::ZhCn => Self::EnUs,
            Self::EnUs => Self::ZhCn,
        }
    }

    pub const fn native_label(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::EnUs => "English",
        }
    }
}

impl AsRef<str> for UiLocale {
    fn as_ref(&self) -> &str {
        self.as_code()
    }
}

impl fmt::Display for UiLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_code())
    }
}

/// Trait converting `niridesk_ipc::UiLocale`, `niridesk_design::UiLocale`, or `"zh_CN"`/`"en_US"`
/// strings into [`UiLocale`].
pub trait IntoUiLocale {
    fn into_ui_locale(self) -> UiLocale;
}

impl<T: AsRef<str>> IntoUiLocale for T {
    fn into_ui_locale(self) -> UiLocale {
        UiLocale::from_code(self.as_ref())
    }
}

/// Select the pure-Chinese (`zh`) or pure-English (`en`) static UI copy for `locale`.
#[inline]
pub fn tr(locale: impl IntoUiLocale, zh: &'static str, en: &'static str) -> &'static str {
    match locale.into_ui_locale() {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Select borrowed pure-Chinese (`zh`) or pure-English (`en`) UI copy for `locale`.
#[inline]
pub fn tr_str<'a>(locale: impl IntoUiLocale, zh: &'a str, en: &'a str) -> &'a str {
    match locale.into_ui_locale() {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Const-friendly selector for compile-time single-language copy tables.
#[inline]
pub const fn tr_const(locale: UiLocale, zh: &'static str, en: &'static str) -> &'static str {
    match locale {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Return `true` if `ch` is a CJK ideograph, Kana, Hangul, or CJK fullwidth punctuation glyph.
pub const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0x20000..=0x2CEAF
    )
}

/// Return `true` if `text` contains any CJK character or CJK fullwidth punctuation.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

/// Defect classification returned by [`validate_single_language_copy`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CopyViolation {
    #[error("forbidden meta/report phrase '{phrase}' found in UI copy: {text:?}")]
    ForbiddenMetaPhrase { phrase: &'static str, text: String },

    #[error("CJK characters are forbidden in en_US UI copy: {text:?}")]
    CjkInEnglishCopy { text: String },

    #[error("mixed bilingual ' · ' / ' / ' concatenation forbidden in zh_CN UI copy: {text:?}")]
    BilingualConcatenation { text: String },

    #[error("non-proper-noun English word '{token}' forbidden in zh_CN UI copy: {text:?}")]
    DisallowedEnglishInChinese { token: String, text: String },
}

const FORBIDDEN_META_CJK: &[&str] = &["取代", "旧面板", "非单纯换色", "零子进程", "旧版"];

const FORBIDDEN_META_ASCII_LOWER: &[&str] = &[
    "ext-session-lock",
    "domain 01",
    "domain 02",
    "domain 03",
    "domain 04",
    "domain 05",
    "domain 06",
    "domain 07",
    "domain 08",
    "domain 09",
    "domain 10",
    "01 blueprint",
];

/// Strict allowlist of genuine technical acronyms, hardware/software proper nouns, and keyboard
/// keycap names permitted in Latin script inside `zh_CN` UI copy.
const ALLOWED_ZH_LATIN_PROPER_NOUNS: &[&str] = &[
    // Network & Connectivity
    "Wi-Fi",
    "WiFi",
    "WLAN",
    "LAN",
    "WAN",
    "DNS",
    "DHCP",
    "IPv4",
    "IPv6",
    "IP",
    "MAC",
    "MTU",
    "SSH",
    "VPN",
    "WireGuard",
    "OpenVPN",
    "Tailscale",
    "SOCKS5",
    "Hosts",
    "NetworkManager",
    "Bluetooth",
    "BLE",
    "LDAC",
    "aptX",
    "aptX-HD",
    "AAC",
    "SBC",
    "SBC-XQ",
    "A2DP",
    "HFP",
    "HSP",
    // Audio, Media & Desktop Bus
    "PipeWire",
    "WirePlumber",
    "PulseAudio",
    "ALSA",
    "EasyEffects",
    "WebRTC",
    "AEC",
    "MPRIS",
    "DBus",
    "D-Bus",
    "SNI",
    "OSD",
    "HUD",
    // Compositor, Toolkits & Input Methods
    "Wayland",
    "XWayland",
    "X11",
    "Niri",
    "KDL",
    "GTK",
    "GTK3",
    "GTK4",
    "Libadwaita",
    "Qt",
    "Qt5",
    "Qt6",
    "Qt6ct",
    "KDE",
    "Fcitx5",
    "Rime",
    "Mozc",
    "Hangul",
    "ClassicUI",
    "fcitx5-configtool",
    "fcitx5-chinese-addons",
    "fcitx5-rime",
    "fcitx5-gtk",
    "fcitx5-qt",
    "fcitx5-mozc",
    "fcitx5-hangul",
    "text-input-v3",
    "Electron",
    "Chromium",
    "Chrome",
    "XMODIFIERS",
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "Emoji",
    "XKB",
    "IME",
    "Fontconfig",
    "fc-list",
    "gsettings",
    "Nerd",
    "Font",
    // Ecosystem Applications & System Tools
    "Alacritty",
    "Foot",
    "Kitty",
    "Ghostty",
    "WezTerm",
    "Konsole",
    "Starship",
    "OSC52",
    "Fish",
    "Bash",
    "Zsh",
    "Yazi",
    "Zed",
    "zeditor",
    "Neovim",
    "nvim",
    "Nautilus",
    "nvtop",
    "doggo",
    "greetd",
    "btop",
    "cava",
    "mpv",
    "mpvpaper",
    "satty",
    "grim",
    "slurp",
    "tesseract",
    "Steam",
    "Docker",
    "Podman",
    "Waydroid",
    "Android",
    "LXC",
    "cgroup",
    "cpuset",
    "Libvirt",
    "KVM",
    "QEMU",
    "systemd",
    "journalctl",
    "pacman",
    "AUR",
    "paru",
    "paru-bin",
    "yay-bin",
    "base-devel",
    "git",
    "makepkg",
    "PKGBUILD",
    "sudo",
    "BottomUp",
    "SudoLoop",
    "CombinedUpgrade",
    "CleanAfter",
    "Rust",
    "reflector",
    "aur.archlinux.org",
    "Mirrorlist",
    "RTT",
    "environment.d",
    "tar.gz",
    "Flatpak",
    "Polkit",
    "PAM",
    "Passkey",
    "Passkeys",
    "FIDO2",
    "CTAP",
    "CTAP2",
    "WebAuthn",
    "OpenSSH",
    "Ed25519",
    "ES256",
    "P-256",
    "Argon2id",
    "ChaCha20-Poly1305",
    "SSH_AUTH_SOCK",
    "Secret",
    "Service",
    "TPM2",
    "YubiKey",
    "fprintd",
    "uhid",
    "SK",
    "PIN",
    "SHA256",
    "SHA-256",
    "RP",
    "ID",
    "ndvault",
    "ssh-ed25519",
    "sk-ssh-ed25519",
    "UFW",
    "firewalld",
    "UDisks2",
    "scx",
    "scx-scheds",
    "GameMode",
    "gamemoded",
    "MangoHud",
    "mangohud",
    "MangoHud.conf",
    "Proton",
    "Wine",
    "Lutris",
    // Display, Storage & Silicon Hardware
    "VRR",
    "HDR",
    "SDR",
    "DDC/CI",
    "DDC",
    "CI",
    "EDID",
    "DP",
    "HDMI",
    "eDP",
    "USB",
    "USB-C",
    "Thunderbolt",
    "PCIe",
    "IOMMU",
    "Mbps",
    "NVMe",
    "SSD",
    "HDD",
    "SATA",
    "SMART",
    "smartctl",
    "sysfs",
    "fstab",
    "ZRAM",
    "Swap",
    "Btrfs",
    "ext4",
    "CPU",
    "GPU",
    "P",
    "E",
    "HT",
    "SMT",
    "GHz",
    "MHz",
    "cpu_affinity_prefs.json",
    "MEM",
    "NET",
    "iGPU",
    "dGPU",
    "VRAM",
    "RAM",
    "DDR4",
    "DDR5",
    "Intel",
    "Arc",
    "B580",
    "AMD",
    "NVIDIA",
    "Xe",
    "xe",
    "VA-API",
    "VAAPI",
    "NVENC",
    "FFmpeg",
    "ffmpeg",
    "Vulkan",
    "OpenGL",
    "DRM",
    "DRI",
    "Mesa",
    // Color Science, Formats & AI
    "OKLCH",
    "OKLab",
    "APCA",
    "Lc",
    "sRGB",
    "RGB",
    "RGBA",
    "ARGB",
    "Razer",
    "HEX",
    "ANSI",
    "WCAG",
    "AA",
    "AAA",
    "DPI",
    "HiDPI",
    "Hz",
    "FPS",
    "AI",
    "LLM",
    "API",
    "SSE",
    "TLS",
    "URL",
    "HTTP",
    "HTTPS",
    "JSON",
    "TOML",
    "YAML",
    "INI",
    "SQL",
    "SQLite",
    "WAL",
    "OCR",
    "PNG",
    "JPG",
    "JPEG",
    "WEBP",
    "SVG",
    "MP4",
    "MKV",
    "WEBM",
    "PDF",
    "ZIP",
    "MIME",
    "I2C",
    "PS/2",
    "PS2",
    "OpenAI",
    "Gemini",
    "DeepSeek",
    "Ollama",
    // Suite & Brand Proper Nouns
    "NiriDesk",
    "niridesk-wallpaperd",
    "niridesk-capture",
    "niridesk-greeter",
    "niridesk-rgb",
    "niridesk-lock",
    "niridesk-ctl",
    "niridesk-shell",
    "niridesk-studio",
    "niridesk-stage",
    "niridesk",
    "Spatial",
    "Rail",
    "Miku",
    "Studio",
    "Omni-Ray",
    "Arch",
    "Linux",
    // Additional Linux/Arch Kernel, Driver, Codec, Package & Portal Proper Nouns
    "UUID",
    "PARTUUID",
    "TRIM",
    "PSR",
    "iHD",
    "i915",
    "amdgpu",
    "nouveau",
    "XDG",
    "Portal",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "xdg-desktop-portal-gnome",
    "xdg-mime",
    "SwayNC",
    "sched_ext",
    "scx_lavd",
    "scx_bpfland",
    "scx_rusty",
    "scx_flash",
    "EEVDF",
    "EPP",
    "THP",
    "GRUB",
    "systemd-boot",
    "systemd-oomd",
    "fstrim",
    "Snapper",
    "coredump",
    "systemd-coredump",
    "coredumpctl",
    "fwupd",
    "fwupdmgr",
    "LVFS",
    "CUPS",
    "IPP",
    "uvcvideo",
    "V4L2",
    "TTY",
    "KEYMAP",
    "FONT",
    "LANG",
    "wheel",
    "tmpfiles",
    "tmpfiles.d",
    "locale.conf",
    "vconsole.conf",
    "polkit-1",
    "Diff",
    "pacnew",
    "pacsave",
    "modprobe",
    "ReBAR",
    "RPM",
    "TCP",
    "TCP6",
    "UDP",
    "UDP6",
    "IOPS",
    "B/s",
    "KB/s",
    "MB/s",
    "GB/s",
    "KiB/s",
    "MiB/s",
    "GiB/s",
    "hwmon",
    "udev",
    "uaccess",
    "logind",
    "UPower",
    "BlueZ",
    "HID",
    "hidraw",
    "2.4GHz",
    "zstd",
    "lz4",
    "libpulse",
    "libddcutil",
    "libpam",
    "xkbcommon",
    "linux-wallpaperengine",
    "X-Ray",
    "X-ray",
    "XRay",
    "fps",
    "gpu-screen-recorder",
    "intel-media-driver",
    "checkupdates",
    "yay",
    "wl-copy",
    "wl-paste",
    "Kvantum",
    "Breeze",
    "Fusion",
    "Papirus",
    "Papirus-Dark",
    "Papirus-Light",
    "Dolphin",
    "H264",
    "H.264",
    "HEVC",
    "H.265",
    "AV1",
    "Opus",
    "FLAC",
    "PCM",
    "PWM",
    "ACPI",
    "ASPM",
    "ALPM",
    "RAPL",
    "AC",
    "UEFI",
    "BIOS",
    "TPM",
    "LUKS",
    "NTP",
    "RTC",
    "PID",
    "UID",
    "GID",
    "FD",
    "IPC",
    "RPC",
    "CLI",
    "TUI",
    "GUI",
    // Keyboard Keycap Proper Names (excluding directional words like Left/Right!)
    "Mod",
    "Super",
    "Ctrl",
    "Alt",
    "Shift",
    "Tab",
    "Esc",
    "Escape",
    "Enter",
    "Return",
    "Space",
    "Backspace",
    "Delete",
    "Del",
    "Home",
    "End",
    "PgUp",
    "PgDn",
    "CapsLock",
    "NumLock",
    "PrtSc",
    "Print",
];

fn is_numeric_unit_or_version(token: &str) -> bool {
    if let Some(rest) = token.strip_prefix('v').or_else(|| token.strip_prefix('V'))
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }

    // Screen resolutions like `3840x2160` or scale factors like `1.25x`.
    if let Some((lhs, rhs)) = token.split_once('x').or_else(|| token.split_once('X'))
        && !lhs.is_empty()
        && lhs.chars().any(|c| c.is_ascii_digit())
        && lhs.chars().all(|c| c.is_ascii_digit() || c == '.')
        && rhs.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }

    // Function keys `F1`..`F24` (require strict numeric suffix so `Fn`/`FA`/`FB` are rejected).
    if let Some(rest) = token.strip_prefix('F')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit())
        && matches!(rest.parse::<u8>(), Ok(1..=24))
    {
        return true;
    }

    // Output connector IDs & Linux device nodes like `DP-6`, `HDMI-A-1`, `eDP-1`, `card0`.
    for prefix in ["DP-", "HDMI-", "eDP-", "DVI-", "USB-", "card", "renderD", "nvme"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'A' || c == 'B' || c == 'n' || c == 'p')
        {
            return true;
        }
    }

    // Standard 6-byte colon-separated MAC addresses (`6C:2F:80:90:A3:7A`).
    if token.contains(':') {
        let octets: Vec<&str> = token.split(':').collect();
        if octets.len() == 6
            && octets
                .iter()
                .all(|o| o.len() == 2 && o.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return true;
        }
    }

    // Numeric measurements with technical units (`160Hz`, `48kHz`, `512MiB`, `14ms`, `65°C`, `4K`, `1080p`).
    let num_end = token
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(token.len());
    if num_end == 0 || !token[..num_end].chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let unit = token[num_end..].trim_start_matches('°');
    matches!(
        unit,
        "Hz" | "kHz"
            | "MHz"
            | "GHz"
            | "ms"
            | "us"
            | "ns"
            | "s"
            | "m"
            | "h"
            | "px"
            | "pt"
            | "B"
            | "KB"
            | "KiB"
            | "MB"
            | "MiB"
            | "GB"
            | "GiB"
            | "TB"
            | "TiB"
            | "B/s"
            | "K/s"
            | "M/s"
            | "G/s"
            | "KB/s"
            | "MB/s"
            | "GB/s"
            | "KiB/s"
            | "MiB/s"
            | "GiB/s"
            | "M"
            | "G"
            | "bps"
            | "Kbps"
            | "Mbps"
            | "Gbps"
            | "W"
            | "Wh"
            | "mW"
            | "V"
            | "mV"
            | "A"
            | "mA"
            | "C"
            | "K"
            | "p"
            | "x"
    )
}

fn is_keychord_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('+').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    let has_modifier = parts[..parts.len() - 1]
        .iter()
        .all(|m| matches!(*m, "Mod" | "Super" | "Ctrl" | "Alt" | "Shift" | "XF86"));
    if !has_modifier {
        return false;
    }
    let key = parts[parts.len() - 1];
    // Final key segment must be a single ASCII alphanumeric/symbol key, F1..F24, known keycap,
    // or XF86 media/hardware keysym (never arbitrary English prose like `Super+hello`).
    (key.len() == 1 && key.bytes().all(|b| b.is_ascii_graphic()))
        || is_numeric_unit_or_version(key)
        || matches_allowed_proper_noun(key)
        || parts.contains(&"XF86")
        || matches!(
            key,
            "Left" | "Right" | "Up" | "Down" | "Wheel" | "Scroll" | "Click" | "Slash" | "Minus"
                | "Equal" | "Comma" | "Period" | "BackSpace" | "Page_Up" | "Page_Down"
        )
}

fn matches_allowed_proper_noun(candidate: &str) -> bool {
    ALLOWED_ZH_LATIN_PROPER_NOUNS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(candidate))
}

fn is_technical_filename_or_sysctl(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();

    // Kernel sysctl keys (e.g. `vm.swappiness`, `kernel.yama.ptrace_scope`, `fs.inotify.max_user_watches`).
    for prefix in ["vm.", "kernel.", "fs.", "net.", "xe."] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        {
            return true;
        }
    }

    // Technical config, systemd unit, shared library, and data filenames (e.g. `config.kdl`, `libpam.so.0`).
    const ALLOWED_FILE_EXTS: &[&str] = &[
        ".kdl",
        ".json",
        ".toml",
        ".yaml",
        ".yml",
        ".conf",
        ".css",
        ".ini",
        ".theme",
        ".fish",
        ".lua",
        ".rules",
        ".service",
        ".target",
        ".timer",
        ".socket",
        ".desktop",
        ".so",
        ".traineddata",
        ".db",
        ".sqlite",
        ".pacnew",
        ".pacsave",
        ".bak",
        ".tar.gz",
    ];
    for ext in ALLOWED_FILE_EXTS {
        if let Some(stem) = lower.strip_suffix(ext)
            && !stem.is_empty()
            && stem
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
        {
            return true;
        }
    }
    if let Some((stem, ver)) = lower.split_once(".so.")
        && !stem.is_empty()
        && !ver.is_empty()
        && ver.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }

    false
}

fn is_allowed_zh_latin_token(raw_token: &str) -> bool {
    let trimmed = raw_token.trim_matches(|c: char| {
        matches!(
            c,
            ',' | '.' | ':' | ';' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
        )
    });
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    // User handles (`@archuser`), hex colors (`#39c5bb`), and POSIX paths (`/etc/...`, `~/.config/...`).
    if trimmed.starts_with('@') && trimmed.len() > 1 {
        return true;
    }
    if let Some(hex) = trimmed.strip_prefix('#')
        && matches!(hex.len(), 6 | 8)
        && hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        return true;
    }
    if trimmed.starts_with('/') || trimmed.starts_with("~/") {
        return true;
    }
    if is_keychord_token(trimmed)
        || is_numeric_unit_or_version(trimmed)
        || is_technical_filename_or_sysctl(trimmed)
    {
        return true;
    }
    if matches_allowed_proper_noun(trimmed) {
        return true;
    }
    // Slash-joined proper nouns such as `GTK3/GTK4`, `VA-API/Vulkan`, `SSH/Tailscale`.
    if trimmed.contains('/')
        && trimmed
            .split('/')
            .all(|part| !part.is_empty() && matches_allowed_proper_noun(part))
    {
        return true;
    }
    // Canonical IANA timezone identifiers (`Asia/Shanghai`, `America/New_York`, `UTC`, `UTC+8`, etc.).
    if is_iana_timezone_token(trimmed) {
        return true;
    }
    false
}

fn is_iana_timezone_token(token: &str) -> bool {
    if matches!(token, "UTC" | "GMT" | "IANA" | "NTP") {
        return true;
    }
    if let Some(rest) = token.strip_prefix("UTC").or_else(|| token.strip_prefix("GMT"))
        && (rest.starts_with('+') || rest.starts_with('-'))
        && rest.len() >= 2
        && rest[1..].chars().all(|c| c.is_ascii_digit() || c == ':')
    {
        return true;
    }
    const IANA_REGIONS: &[&str] = &[
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Etc",
        "Europe",
        "Indian",
        "Pacific",
    ];
    if let Some((region, rest)) = token.split_once('/')
        && IANA_REGIONS.contains(&region)
        && !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/'))
    {
        return true;
    }
    false
}

/// Validate that a user-facing UI string strictly obeys single-language rules for `locale`
/// and contains zero engineering report / comparison meta-copy.
pub fn validate_single_language_copy(
    locale: impl IntoUiLocale,
    text: &str,
) -> Result<(), CopyViolation> {
    let loc = locale.into_ui_locale();

    for &phrase in FORBIDDEN_META_CJK {
        if text.contains(phrase) {
            return Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: text.to_string(),
            });
        }
    }

    let lower = text.to_ascii_lowercase();
    for &phrase in FORBIDDEN_META_ASCII_LOWER {
        if lower.contains(phrase) {
            return Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: text.to_string(),
            });
        }
    }

    match loc {
        UiLocale::EnUs => {
            if contains_cjk(text) {
                return Err(CopyViolation::CjkInEnglishCopy {
                    text: text.to_string(),
                });
            }
            Ok(())
        }
        UiLocale::ZhCn => {
            // Detect side-by-side `" · "` or `" | "` bilingual concatenation where one side has CJK
            // and another side is non-CJK English prose.
            for sep in ['·', '|'] {
                if text.contains(sep) {
                    let parts: Vec<&str> = text.split(sep).map(str::trim).collect();
                    let any_cjk = parts.iter().any(|p| contains_cjk(p));
                    if any_cjk {
                        for part in &parts {
                            if !part.is_empty()
                                && !contains_cjk(part)
                                && part.chars().any(|c| c.is_ascii_alphabetic())
                                && !part
                                    .split_whitespace()
                                    .all(is_allowed_zh_latin_token)
                            {
                                return Err(CopyViolation::BilingualConcatenation {
                                    text: text.to_string(),
                                });
                            }
                        }
                    }
                }
            }

            // Every ASCII word inside `zh_CN` copy MUST be a genuine proper noun, technical acronym,
            // keycap/keychord, handle, hex color, path, or numeric unit!
            let mut token = String::new();
            for ch in text.chars() {
                if ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '+' | '-' | '/' | '.' | '@' | '#' | ':' | '°')
                {
                    token.push(ch);
                } else if !token.is_empty() {
                    if !is_allowed_zh_latin_token(&token) {
                        return Err(CopyViolation::DisallowedEnglishInChinese {
                            token,
                            text: text.to_string(),
                        });
                    }
                    token.clear();
                }
            }
            if !token.is_empty() && !is_allowed_zh_latin_token(&token) {
                return Err(CopyViolation::DisallowedEnglishInChinese {
                    token,
                    text: text.to_string(),
                });
            }

            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tr_helper_selects_strict_active_locale() {
        assert_eq!(tr(UiLocale::ZhCn, "外观与主题", "Appearance & Themes"), "外观与主题");
        assert_eq!(
            tr(UiLocale::EnUs, "外观与主题", "Appearance & Themes"),
            "Appearance & Themes"
        );
        assert_eq!(tr("zh_CN", "左侧", "Left"), "左侧");
        assert_eq!(tr("en_US", "左侧", "Left"), "Left");
    }

    #[test]
    fn validator_catches_all_forbidden_bilingual_and_meta_defects() {
        let forbidden_zh = [
            "视觉与主题 · Visual & Themes",
            "应用 Apps",
            "节能 Eco",
            "左侧 Left",
            "右侧 Right",
            "顶部 Top",
            "底部 Bottom",
            "系统设置 Settings",
            "壁纸 Wallpaper",
            "创意工坊 Workshop",
            "D-Bus 会话总线与 XDG Desktop Portal",
            "输入密码解锁 · Type to unlock",
            "12月07日 星期一 · MON 07 DEC",
            "建筑蓝图 · 01 Blueprint",
            "大写锁定已开启 · CAPS LOCK ON",
            "LOCKED SESSION · 已安全锁定",
            "取代25页旧面板",
            "非单纯换色",
            "零子进程",
            "旧版设置迁移",
            "DOMAIN 01 // 外观",
            "NIRIDESK // EXT-SESSION-LOCK-V1",
            "按下 Fn 键",
            "状态 FA 异常",
        ];

        for bad in forbidden_zh {
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, bad).is_err(),
                "expected ZhCn validator to reject: {bad:?}"
            );
        }

        let forbidden_en = [
            "Visual & Themes · 视觉与主题",
            "Session Locked · 已安全锁定",
            "初音青蓝图",
            "Enter password（输入密码）",
            "DOMAIN 01 // APPEARANCE",
            "NIRIDESK // EXT-SESSION-LOCK-V1",
        ];

        for bad in forbidden_en {
            assert!(
                validate_single_language_copy(UiLocale::EnUs, bad).is_err(),
                "expected EnUs validator to reject: {bad:?}"
            );
        }
    }

    #[test]
    fn validator_accepts_pure_single_language_and_technical_proper_nouns() {
        let valid_zh = [
            "已安全锁定",
            "12月08日 星期二",
            "输入密码解锁",
            "Esc 清空 · Enter 解锁",
            "@archuser · Esc 清空 · Enter 解锁",
            "Wi-Fi 与远程访问",
            "PipeWire 低延迟音频与录屏",
            "Intel Arc B580 硬件编解码",
            "DDC/CI 外接显示器亮度与 VRR 自适应刷新率",
            "NVMe 温度监控与 DDR5 内存占用",
            "Niri 窗口合成器与 Fcitx5 输入法同步",
            "Mod+Space 启动器与剪贴板",
            "3840x2160 @ 160Hz (1.25x)",
            "未安装 linux-wallpaperengine，已自动回退至工坊静态预览图",
            "config.kdl 及所有子模块通过语法校验",
            "ZRAM：已激活，vm.swappiness=60，Btrfs 异步 TRIM：已启用",
            "Pacman 软件源配置",
            "D-Bus 会话总线与 XDG Portal",
            "Firewalld 与 niri/easyeffects 状态正常",
            "按下 F1 或 F24 查看帮助",
        ];

        for good in valid_zh {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, good),
                Ok(()),
                "expected ZhCn validator to accept: {good:?}"
            );
        }

        let valid_en = [
            "Session Locked",
            "Tue, Dec 08",
            "Enter password to unlock",
            "Esc Clear · Enter Unlock",
            "@archuser · Esc Clear · Enter Unlock",
            "Appearance & Themes",
            "Intel Arc B580 Hardware Encoder",
        ];

        for good in valid_en {
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, good),
                Ok(()),
                "expected EnUs validator to accept: {good:?}"
            );
        }
    }

    #[test]
    fn validator_accepts_all_f1_to_f24_and_rejects_fn_or_fa() {
        for n in 1..=24 {
            let zh = format!("按下 F{n} 查看快捷键");
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, &zh),
                Ok(()),
                "expected ZhCn validator to accept F{n}: {zh:?}"
            );
            let en = format!("Press F{n} for help");
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &en),
                Ok(())
            );
        }

        for bad_zh in ["按下 Fn 键", "状态 FA 异常", "按下 F0 键", "按下 F25 键"] {
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, bad_zh).is_err(),
                "expected ZhCn validator to reject {bad_zh:?}"
            );
        }

        for hw_zh in [
            "桌面会话启动时自动开启 NumLock",
            "蓝牙适配器 6C:2F:80:90:A3:7A 已就绪",
        ] {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, hw_zh),
                Ok(()),
                "expected ZhCn validator to accept {hw_zh:?}"
            );
        }
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, "无效地址 6C:2F:80").is_err(),
            "truncated MAC-like string must still be rejected"
        );

        for malformed_unit in ["参数 -ms 无效", "标志 +s 异常", "缩放 .x 未设置", "单位 -C 缺失数字"] {
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, malformed_unit).is_err(),
                "digitless sign/dot unit prefix must be rejected: {malformed_unit:?}"
            );
        }
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, "温度 -5°C · 缩放 1.25x · 偏移 +12V"),
            Ok(())
        );
    }

    #[test]
    fn validator_accepts_wave2_studio_modern_technical_allowlist_terms() {
        let valid_zh = [
            "动态壁纸引擎 niridesk-wallpaperd 运行正常",
            "截图与录屏服务 niridesk-capture 已就绪",
            "登录界面 niridesk-greeter 与 greetd 配置同步",
            "灯效控制器 niridesk-rgb 已接管 ARGB 与 Razer 设备",
            "回报率调节 (Hz) 与鼠标 DPI 档位",
            "终端文件管理器 Yazi 与图形文件管理器 Nautilus",
            "编辑器 Zed 与 Neovim 主题实时同步至 niridesk_palette.lua",
            "图标主题 Papirus / Papirus-Dark / Papirus-Light 与 Fusion 控件样式",
            "显卡监控工具 nvtop 与网络诊断工具 doggo",
            "设备权限规则 65-niridesk-rgb.rules 已应用",
            "Arch Mirrorlist 测速与 RTT 延迟排序",
            "独立配置 environment.d 与便携迁移包 niridesk-bundle.tar.gz",
        ];

        for copy in valid_zh {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, copy),
                Ok(()),
                "expected ZhCn validator to accept Wave 2 technical copy: {copy:?}"
            );
        }

        let valid_en = [
            "niridesk-wallpaperd, niridesk-capture, niridesk-greeter, niridesk-rgb",
            "Yazi, Zed, Neovim, Nautilus, nvtop, doggo, greetd",
            "Fusion style with Papirus icons, Razer DPI / Hz and ARGB zones",
        ];
        for copy in valid_en {
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, copy),
                Ok(()),
                "expected EnUs validator to accept Wave 2 technical copy: {copy:?}"
            );
        }
    }

    #[test]
    fn validator_accepts_resource_io_units_and_socket_nouns() {
        let valid_zh = [
            "网络吞吐与物理磁盘读写实时监控 (MB/s · KB/s · IOPS)",
            "文件描述符 FD 与活跃 TCP / TCP6 / UDP / UDP6 套接字",
            "实时速率 128.4 MB/s · 512.0 MiB/s · 4096 IOPS",
        ];
        for copy in valid_zh {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, copy),
                Ok(()),
                "expected ZhCn validator to accept resource_io copy: {copy:?}"
            );
        }
    }

    #[test]
    fn validator_accepts_all_in_one_aur_ime_and_terminal_proper_nouns() {
        let valid_zh = [
            "一键安装 paru-bin 或 yay-bin（自动检测 base-devel 与 git，免手动 makepkg）",
            "无法连接 aur.archlinux.org，当前仅展示本地外部包清单",
            "Fcitx5 输入法与 Rime / Mozc / Hangul 及 Electron text-input-v3 集成",
            "统一配置 Alacritty、Foot、Kitty、Ghostty、WezTerm 终端与 Starship 提示符",
            "开启 BottomUp、SudoLoop、CombinedUpgrade 与 CleanAfter 与 OSC52 剪贴板",
        ];
        for copy in valid_zh {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, copy),
                Ok(()),
                "expected ZhCn validator to accept All-in-One proper noun copy: {copy:?}"
            );
        }
    }
}
