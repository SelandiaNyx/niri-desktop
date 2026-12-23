//! Portable `.ndtheme` shareable theme pack codec with strict validation and symlink-safe I/O.
//!
//! ## What This Module Owns
//! - [`ThemePack`] schema (`schema_version = "v1"`) representing a self-contained dynamic/curated
//!   visual configuration (`name`, `author`, `mode`, `dynamic_variant`, `seed_hex`,
//!   `optical_frost_ring`, `corner_profile`, `glass_opacity`, `font_scale`, optional `hue_nudge_deg`
//!   and `chroma_scale`).
//! - Zero-dependency strict RFC 8259 JSON codec (`encode_theme_pack_json`, `decode_theme_pack_json`)
//!   keeping `niridesk-design` deps at `serde + thiserror` only.
//! - Security-hardened filesystem helpers: [`export_theme_pack`], [`import_theme_pack`],
//!   [`snapshot_before_apply`], [`default_theme_packs_dir`], and [`theme_pack_slug`].
//! - [`resolve_theme_pack`] converting a validated pack into a contrast-verified [`ResolvedTheme`].
//!
//! ## What This Module Does NOT Own
//! - Wallpaper pixel quantization (`color_field/quantize.rs`), GTK CSS rendering (`gtk_css.rs`),
//!   or Studio UI dialogs (`niridesk-studio::domains::appearance::theme_packs_schedule`).
//!
//! ## Security & Fault-Isolation Boundaries
//! - Rejects payloads exceeding [`MAX_THEME_PACK_BYTES`] (`32 KiB`), invalid hex colors, `NaN`/`Inf`
//!   or out-of-range numeric values, control characters in strings, and unsupported schema versions.
//! - Rejects symlink targets and symlink parent directories using `symlink_metadata` and POSIX
//!   `O_NOFOLLOW` so importing/exporting a theme pack can never traverse or overwrite arbitrary files.
//! - Writes atomically via temp file (`0600`) + `rename`.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::color_field::{
    DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    solve_dynamic_theme_tuned,
};
use crate::contrast::Rgb;
use crate::tokens::{
    ColorMode, CornerProfile, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE, ResolvedTheme,
};

/// Current portable `.ndtheme` schema version tag.
pub const THEME_PACK_SCHEMA_VERSION: &str = "v1";

/// Maximum permitted serialized `.ndtheme` file size (32 KiB).
pub const MAX_THEME_PACK_BYTES: usize = 32 * 1024;

/// Maximum permitted character count for `name` and `author`.
const MAX_METADATA_CHARS: usize = 64;

/// Maximum permitted nesting depth for JSON parsing.
const MAX_JSON_DEPTH: usize = 8;

/// Linux `O_NOFOLLOW` open flag so kernel refuses trailing symlinks without TOCTOU races.
const O_NOFOLLOW: i32 = 0o400_000;

static PACK_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Strict validation and I/O errors for portable `.ndtheme` theme packs.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ThemePackError {
    #[error("theme pack exceeds size limit ({bytes} bytes > {max} bytes)")]
    Oversized { bytes: usize, max: usize },

    #[error("invalid .ndtheme JSON: {0}")]
    InvalidJson(String),

    #[error("unsupported .ndtheme schema_version '{0}' (expected 'v1')")]
    UnsupportedSchema(String),

    #[error("invalid field '{field}': {reason}")]
    InvalidField { field: &'static str, reason: String },

    #[error("invalid color hex '{0}'")]
    InvalidColor(String),

    #[error("symlink path rejected for safety: {0}")]
    SymlinkRejected(PathBuf),

    #[error("theme pack I/O error: {0}")]
    Io(String),
}

/// Portable, shareable `.ndtheme` visual configuration descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemePack {
    pub schema_version: String,
    pub name: String,
    pub author: String,
    pub mode: ColorMode,
    pub dynamic_variant: DynamicVariant,
    pub seed_hex: String,
    pub optical_frost_ring: bool,
    pub corner_profile: CornerProfile,
    pub glass_opacity: f32,
    pub font_scale: f32,
    pub hue_nudge_deg: Option<f64>,
    pub chroma_scale: Option<f64>,
}

impl Default for ThemePack {
    fn default() -> Self {
        Self {
            schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
            name: "NiriDesk".to_string(),
            author: "Local".to_string(),
            mode: ColorMode::Dark,
            dynamic_variant: DynamicVariant::TonalSpot,
            seed_hex: "#39c5bb".to_string(),
            optical_frost_ring: true,
            corner_profile: CornerProfile::SoftTactile,
            glass_opacity: 0.88,
            font_scale: 1.0,
            hue_nudge_deg: None,
            chroma_scale: None,
        }
    }
}

/// Resolve `$XDG_DATA_HOME/niridesk/theme-packs` (falling back to `$HOME/.local/share/...`).
pub fn default_theme_packs_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("niridesk").join("theme-packs"))
}

/// Convert an arbitrary theme name into a safe filesystem filename stem (`[a-z0-9-]`, max 48 chars).
pub fn theme_pack_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && slug.len() < 48 {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "custom-theme".to_string()
    } else {
        trimmed.to_string()
    }
}

fn validate_metadata_text(
    field: &'static str,
    raw: &str,
    allow_empty: bool,
) -> Result<String, ThemePackError> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(ThemePackError::InvalidField {
            field,
            reason: "control characters are forbidden".to_string(),
        });
    }
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(ThemePackError::InvalidField {
            field,
            reason: "must not be empty".to_string(),
        });
    }
    if trimmed.chars().count() > MAX_METADATA_CHARS {
        return Err(ThemePackError::InvalidField {
            field,
            reason: format!("exceeds {MAX_METADATA_CHARS} characters"),
        });
    }
    Ok(trimmed.to_string())
}

/// Strictly validate and normalize every field in `pack`.
pub fn validate_theme_pack(pack: &ThemePack) -> Result<ThemePack, ThemePackError> {
    if pack.schema_version.trim() != THEME_PACK_SCHEMA_VERSION {
        return Err(ThemePackError::UnsupportedSchema(
            pack.schema_version.clone(),
        ));
    }
    let name = validate_metadata_text("name", &pack.name, false)?;
    let author = validate_metadata_text("author", &pack.author, true)?;

    let seed = Rgb::from_hex(&pack.seed_hex)
        .map_err(|_| ThemePackError::InvalidColor(pack.seed_hex.clone()))?;

    if !pack.glass_opacity.is_finite()
        || !(MIN_OPACITY_OVERRIDE..=MAX_OPACITY_OVERRIDE).contains(&pack.glass_opacity)
    {
        return Err(ThemePackError::InvalidField {
            field: "glass_opacity",
            reason: format!(
                "must be finite within {MIN_OPACITY_OVERRIDE:.2}..={MAX_OPACITY_OVERRIDE:.2}"
            ),
        });
    }

    if !pack.font_scale.is_finite()
        || !(MIN_FONT_SCALE..=MAX_FONT_SCALE).contains(&pack.font_scale)
    {
        return Err(ThemePackError::InvalidField {
            field: "font_scale",
            reason: format!("must be finite within {MIN_FONT_SCALE:.2}..={MAX_FONT_SCALE:.2}"),
        });
    }

    let hue_nudge_deg = match pack.hue_nudge_deg {
        Some(v) => {
            if !v.is_finite() || !(MIN_HUE_NUDGE_DEG..=MAX_HUE_NUDGE_DEG).contains(&v) {
                return Err(ThemePackError::InvalidField {
                    field: "hue_nudge_deg",
                    reason: format!(
                        "must be finite within {MIN_HUE_NUDGE_DEG:.1}..={MAX_HUE_NUDGE_DEG:.1}"
                    ),
                });
            }
            Some(v)
        }
        None => None,
    };

    let chroma_scale = match pack.chroma_scale {
        Some(v) => {
            if !v.is_finite() || !(MIN_CHROMA_SCALE..=MAX_CHROMA_SCALE).contains(&v) {
                return Err(ThemePackError::InvalidField {
                    field: "chroma_scale",
                    reason: format!(
                        "must be finite within {MIN_CHROMA_SCALE:.2}..={MAX_CHROMA_SCALE:.2}"
                    ),
                });
            }
            Some(v)
        }
        None => None,
    };

    Ok(ThemePack {
        schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
        name,
        author,
        mode: pack.mode,
        dynamic_variant: pack.dynamic_variant,
        seed_hex: seed.to_hex(),
        optical_frost_ring: pack.optical_frost_ring,
        corner_profile: pack.corner_profile,
        glass_opacity: pack.glass_opacity,
        font_scale: pack.font_scale,
        hue_nudge_deg,
        chroma_scale,
    })
}

/// Resolve a validated [`ThemePack`] into a contrast-verified [`ResolvedTheme`].
pub fn resolve_theme_pack(pack: &ThemePack) -> Result<ResolvedTheme, ThemePackError> {
    let clean = validate_theme_pack(pack)?;
    let seed = Rgb::from_hex(&clean.seed_hex)
        .map_err(|_| ThemePackError::InvalidColor(clean.seed_hex.clone()))?;
    let mut theme = solve_dynamic_theme_tuned(
        seed,
        clean.dynamic_variant,
        clean.mode,
        crate::tokens::EyeCareMode::Comfort,
        clean.corner_profile,
        clean.hue_nudge_deg.unwrap_or(0.0),
        clean.chroma_scale.unwrap_or(1.0),
        clean.optical_frost_ring,
    );
    // Apply validated opacity & font_scale cleanly preserving elevation deltas.
    let op = clean.glass_opacity;
    let delta_deck = (theme.elevation.deck_opacity - theme.elevation.rail_opacity).max(0.0);
    let delta_studio = (theme.elevation.studio_opacity - theme.elevation.rail_opacity).max(0.0);
    let delta_osd = (theme.elevation.osd_opacity - theme.elevation.rail_opacity).max(0.0);
    theme.elevation.rail_opacity = op;
    theme.elevation.deck_opacity =
        (op + delta_deck).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.studio_opacity =
        (op + delta_studio).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.osd_opacity =
        (op + delta_osd).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.terminal_opacity = op;
    theme.opacity_override = Some(op);
    theme.font_scale = clean.font_scale;
    Ok(theme)
}

/// Serialize a validated [`ThemePack`] to canonical pretty-printed RFC 8259 JSON.
pub fn encode_theme_pack_json(pack: &ThemePack) -> Result<String, ThemePackError> {
    let clean = validate_theme_pack(pack)?;
    let hue_line = match clean.hue_nudge_deg {
        Some(v) => format!("{v:.2}"),
        None => "null".to_string(),
    };
    let chroma_line = match clean.chroma_scale {
        Some(v) => format!("{v:.3}"),
        None => "null".to_string(),
    };
    let json = format!(
        concat!(
            "{{\n",
            "  \"schema_version\": \"{}\",\n",
            "  \"name\": \"{}\",\n",
            "  \"author\": \"{}\",\n",
            "  \"mode\": \"{}\",\n",
            "  \"dynamic_variant\": \"{}\",\n",
            "  \"seed_hex\": \"{}\",\n",
            "  \"optical_frost_ring\": {},\n",
            "  \"corner_profile\": \"{}\",\n",
            "  \"glass_opacity\": {:.3},\n",
            "  \"font_scale\": {:.3},\n",
            "  \"hue_nudge_deg\": {},\n",
            "  \"chroma_scale\": {}\n",
            "}}\n"
        ),
        escape_json_str(&clean.schema_version),
        escape_json_str(&clean.name),
        escape_json_str(&clean.author),
        clean.mode.as_str(),
        clean.dynamic_variant.as_str(),
        clean.seed_hex,
        if clean.optical_frost_ring { "true" } else { "false" },
        clean.corner_profile.as_str(),
        clean.glass_opacity,
        clean.font_scale,
        hue_line,
        chroma_line,
    );
    if json.len() > MAX_THEME_PACK_BYTES {
        return Err(ThemePackError::Oversized {
            bytes: json.len(),
            max: MAX_THEME_PACK_BYTES,
        });
    }
    Ok(json)
}

/// Strictly parse and validate a `.ndtheme` JSON document.
pub fn decode_theme_pack_json(input: &str) -> Result<ThemePack, ThemePackError> {
    if input.len() > MAX_THEME_PACK_BYTES {
        return Err(ThemePackError::Oversized {
            bytes: input.len(),
            max: MAX_THEME_PACK_BYTES,
        });
    }
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(ThemePackError::InvalidJson(
            "unexpected trailing characters".to_string(),
        ));
    }
    let JsonValue::Object(map) = root else {
        return Err(ThemePackError::InvalidJson(
            "root value must be a JSON object".to_string(),
        ));
    };

    let req_str = |key: &'static str| -> Result<String, ThemePackError> {
        match map.get(key) {
            Some(JsonValue::Str(s)) => Ok(s.clone()),
            Some(_) => Err(ThemePackError::InvalidField {
                field: key,
                reason: "expected string".to_string(),
            }),
            None => Err(ThemePackError::InvalidField {
                field: key,
                reason: "missing required field".to_string(),
            }),
        }
    };
    let req_bool = |key: &'static str| -> Result<bool, ThemePackError> {
        match map.get(key) {
            Some(JsonValue::Bool(b)) => Ok(*b),
            Some(_) => Err(ThemePackError::InvalidField {
                field: key,
                reason: "expected boolean".to_string(),
            }),
            None => Err(ThemePackError::InvalidField {
                field: key,
                reason: "missing required field".to_string(),
            }),
        }
    };
    let req_num = |key: &'static str| -> Result<f64, ThemePackError> {
        match map.get(key) {
            Some(JsonValue::Num(n)) if n.is_finite() => Ok(*n),
            Some(_) => Err(ThemePackError::InvalidField {
                field: key,
                reason: "expected finite number".to_string(),
            }),
            None => Err(ThemePackError::InvalidField {
                field: key,
                reason: "missing required field".to_string(),
            }),
        }
    };
    let opt_num = |key: &'static str| -> Result<Option<f64>, ThemePackError> {
        match map.get(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(JsonValue::Num(n)) if n.is_finite() => Ok(Some(*n)),
            Some(_) => Err(ThemePackError::InvalidField {
                field: key,
                reason: "expected finite number or null".to_string(),
            }),
        }
    };

    let schema_version = req_str("schema_version")?;
    if schema_version.trim() != THEME_PACK_SCHEMA_VERSION {
        return Err(ThemePackError::UnsupportedSchema(schema_version));
    }

    let mode_raw = req_str("mode")?;
    let mode = ColorMode::from_slug(&mode_raw).ok_or_else(|| ThemePackError::InvalidField {
        field: "mode",
        reason: format!("expected 'dark' or 'light', got '{mode_raw}'"),
    })?;

    let var_raw = req_str("dynamic_variant")?;
    let dynamic_variant =
        DynamicVariant::from_slug(&var_raw).ok_or_else(|| ThemePackError::InvalidField {
            field: "dynamic_variant",
            reason: format!("unknown dynamic variant '{var_raw}'"),
        })?;

    let corner_raw = req_str("corner_profile")?;
    let corner_profile =
        CornerProfile::from_slug(&corner_raw).ok_or_else(|| ThemePackError::InvalidField {
            field: "corner_profile",
            reason: format!("unknown corner profile '{corner_raw}'"),
        })?;

    let raw_pack = ThemePack {
        schema_version,
        name: req_str("name")?,
        author: req_str("author")?,
        mode,
        dynamic_variant,
        seed_hex: req_str("seed_hex")?,
        optical_frost_ring: req_bool("optical_frost_ring")?,
        corner_profile,
        glass_opacity: req_num("glass_opacity")? as f32,
        font_scale: req_num("font_scale")? as f32,
        hue_nudge_deg: opt_num("hue_nudge_deg")?,
        chroma_scale: opt_num("chroma_scale")?,
    };
    validate_theme_pack(&raw_pack)
}

fn reject_if_symlink(path: &Path) -> Result<(), ThemePackError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ThemePackError::SymlinkRejected(path.to_path_buf()));
    }
    Ok(())
}

fn write_pack_atomic(pack: &ThemePack, target: &Path) -> Result<PathBuf, ThemePackError> {
    let payload = encode_theme_pack_json(pack)?;
    reject_if_symlink(target)?;
    let parent = target.parent().ok_or_else(|| {
        ThemePackError::Io(format!("target path has no parent: {}", target.display()))
    })?;
    if !parent.as_os_str().is_empty() {
        reject_if_symlink(parent)?;
        if !parent.exists() {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| ThemePackError::Io(e.to_string()))?;
        }
    }

    let seq = PACK_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".ndtheme-{}-{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(&tmp_path)
        .map_err(|e| ThemePackError::Io(e.to_string()))?;
    if let Err(err) = file.write_all(payload.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ThemePackError::Io(err.to_string()));
    }
    let _ = file.sync_all();
    drop(file);
    reject_if_symlink(target)?;
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ThemePackError::Io(err.to_string()));
    }
    Ok(target.to_path_buf())
}

/// Atomically export a validated [`ThemePack`] to `path` (refusing symlinks, mode `0600`).
pub fn export_theme_pack(pack: &ThemePack, path: &Path) -> Result<PathBuf, ThemePackError> {
    write_pack_atomic(pack, path)
}

/// Save a backup snapshot (`last-before-import.ndtheme`) inside `backup_dir` before applying an
/// imported theme pack so users can always restore their previous look.
pub fn snapshot_before_apply(
    backup_dir: &Path,
    current: &ThemePack,
) -> Result<PathBuf, ThemePackError> {
    let target = backup_dir.join("last-before-import.ndtheme");
    write_pack_atomic(current, &target)
}

/// Strictly import a `.ndtheme` file, rejecting symlinks (`symlink_metadata` + `O_NOFOLLOW`),
/// non-regular files, oversized blobs (`> 32 KiB`), and invalid payloads.
pub fn import_theme_pack(path: &Path) -> Result<ThemePack, ThemePackError> {
    let meta = fs::symlink_metadata(path).map_err(|e| ThemePackError::Io(e.to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(ThemePackError::SymlinkRejected(path.to_path_buf()));
    }
    if !meta.file_type().is_file() {
        return Err(ThemePackError::Io(format!(
            "not a regular file: {}",
            path.display()
        )));
    }
    if meta.len() > MAX_THEME_PACK_BYTES as u64 {
        return Err(ThemePackError::Oversized {
            bytes: meta.len().min(usize::MAX as u64) as usize,
            max: MAX_THEME_PACK_BYTES,
        });
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            // ELOOP (40) means kernel blocked a symlink swap between stat and open.
            if e.raw_os_error() == Some(40) {
                ThemePackError::SymlinkRejected(path.to_path_buf())
            } else {
                ThemePackError::Io(e.to_string())
            }
        })?;

    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_THEME_PACK_BYTES + 1));
    file.take((MAX_THEME_PACK_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| ThemePackError::Io(e.to_string()))?;
    if bytes.len() > MAX_THEME_PACK_BYTES {
        return Err(ThemePackError::Oversized {
            bytes: bytes.len(),
            max: MAX_THEME_PACK_BYTES,
        });
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ThemePackError::InvalidJson("input is not valid UTF-8".to_string()))?;
    decode_theme_pack_json(&text)
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

// Compact pure-Rust strict RFC 8259 JSON parser (zero external dependencies).
enum JsonValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array,
    Object(BTreeMap<String, JsonValue>),
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ThemePackError> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(ThemePackError::InvalidJson(format!(
                "expected '{}' at byte {}",
                expected as char, self.pos
            ))),
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ThemePackError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ThemePackError::InvalidJson(
                "nesting depth exceeded".to_string(),
            ));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => {
                self.parse_array_skip(depth + 1)?;
                Ok(JsonValue::Array)
            }
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.parse_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Num),
            _ => Err(ThemePackError::InvalidJson(format!(
                "unexpected token at byte {}",
                self.pos
            ))),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, ThemePackError> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(ThemePackError::InvalidJson(format!(
                "invalid literal at byte {}",
                self.pos
            )))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ThemePackError> {
        self.expect_byte(b'{')?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            let val = self.parse_value(depth)?;
            if map.insert(key.clone(), val).is_some() {
                return Err(ThemePackError::InvalidJson(format!(
                    "duplicate key '{key}'"
                )));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => {
                    return Err(ThemePackError::InvalidJson(format!(
                        "expected ',' or '}}' at byte {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_array_skip(&mut self, depth: usize) -> Result<(), ThemePackError> {
        self.expect_byte(b'[')?;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let _ = self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => {
                    return Err(ThemePackError::InvalidJson(format!(
                        "expected ',' or ']' at byte {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, ThemePackError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| {
                        ThemePackError::InvalidJson("unterminated escape".to_string())
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let end = self.pos + 4;
                            if end > self.src.len() {
                                return Err(ThemePackError::InvalidJson(
                                    "short \\u escape".to_string(),
                                ));
                            }
                            let hex = std::str::from_utf8(&self.src[self.pos..end])
                                .map_err(|_| ThemePackError::InvalidJson("bad \\u".to_string()))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| ThemePackError::InvalidJson("bad \\u hex".to_string()))?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                ThemePackError::InvalidJson("invalid unicode scalar".to_string())
                            })?;
                            out.push(ch);
                            self.pos = end;
                        }
                        _ => {
                            return Err(ThemePackError::InvalidJson(format!(
                                "invalid escape '\\{}'",
                                esc as char
                            )));
                        }
                    }
                }
                c if c < 0x20 => {
                    return Err(ThemePackError::InvalidJson(
                        "unescaped control character in string".to_string(),
                    ));
                }
                _ => {
                    // Decode UTF-8 sequence starting at `self.pos`.
                    let rest = std::str::from_utf8(&self.src[self.pos..]).map_err(|_| {
                        ThemePackError::InvalidJson("invalid UTF-8 in string".to_string())
                    })?;
                    let ch = rest.chars().next().ok_or_else(|| {
                        ThemePackError::InvalidJson("unterminated string".to_string())
                    })?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(ThemePackError::InvalidJson(
            "unterminated string".to_string(),
        ))
    }

    fn parse_number(&mut self) -> Result<f64, ThemePackError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let int_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == int_start {
            return Err(ThemePackError::InvalidJson("invalid number".to_string()));
        }
        if self.pos - int_start > 1 && self.src[int_start] == b'0' {
            return Err(ThemePackError::InvalidJson(
                "leading zero in number".to_string(),
            ));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(ThemePackError::InvalidJson(
                    "missing fraction digits".to_string(),
                ));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(ThemePackError::InvalidJson(
                    "missing exponent digits".to_string(),
                ));
            }
        }
        let slice = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| ThemePackError::InvalidJson("invalid number encoding".to_string()))?;
        let val: f64 = slice
            .parse()
            .map_err(|_| ThemePackError::InvalidJson(format!("bad number '{slice}'")))?;
        if !val.is_finite() {
            return Err(ThemePackError::InvalidJson(
                "non-finite number rejected".to_string(),
            ));
        }
        Ok(val)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_field::compute_contrast_shield;

    #[test]
    fn theme_pack_roundtrip_and_slug_and_resolve_aaa() {
        let pack = ThemePack {
            schema_version: "v1".to_string(),
            name: "Aurora Cyan / Night".to_string(),
            author: "NiriDesk".to_string(),
            mode: ColorMode::Dark,
            dynamic_variant: DynamicVariant::Expressive,
            seed_hex: "#39C5BB".to_string(),
            optical_frost_ring: true,
            corner_profile: CornerProfile::ArchitecturalCrisp,
            glass_opacity: 0.85,
            font_scale: 1.05,
            hue_nudge_deg: Some(12.5),
            chroma_scale: Some(1.15),
        };
        let json = encode_theme_pack_json(&pack).expect("encode ok");
        let decoded = decode_theme_pack_json(&json).expect("decode ok");
        assert_eq!(decoded.seed_hex, "#39c5bb");
        assert_eq!(decoded.mode, ColorMode::Dark);
        assert_eq!(decoded.dynamic_variant, DynamicVariant::Expressive);
        assert_eq!(decoded.corner_profile, CornerProfile::ArchitecturalCrisp);
        assert_eq!(decoded.hue_nudge_deg, Some(12.5));
        assert_eq!(decoded.chroma_scale, Some(1.15));

        let resolved = resolve_theme_pack(&decoded).expect("resolve ok");
        assert!(compute_contrast_shield(&resolved).all_pass_aaa);
        assert_eq!(theme_pack_slug("Aurora Cyan / Night"), "aurora-cyan-night");
        assert_eq!(theme_pack_slug("../../../etc"), "etc");
        assert_eq!(theme_pack_slug("中文主题"), "custom-theme");
    }

    #[test]
    fn theme_pack_rejects_adversarial_inputs_and_symlinks() {
        let mut bad = ThemePack {
            seed_hex: "#12zz56".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidColor(_))
        ));

        bad = ThemePack::default();
        bad.glass_opacity = f32::NAN;
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidField {
                field: "glass_opacity",
                ..
            })
        ));

        bad = ThemePack::default();
        bad.font_scale = 2.0;
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidField {
                field: "font_scale",
                ..
            })
        ));

        bad = ThemePack::default();
        bad.hue_nudge_deg = Some(45.0);
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidField {
                field: "hue_nudge_deg",
                ..
            })
        ));

        bad = ThemePack::default();
        bad.chroma_scale = Some(0.2);
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidField {
                field: "chroma_scale",
                ..
            })
        ));

        bad = ThemePack::default();
        bad.name = "Bad\nName".to_string();
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::InvalidField { field: "name", .. })
        ));

        bad = ThemePack::default();
        bad.schema_version = "v99".to_string();
        assert!(matches!(
            validate_theme_pack(&bad),
            Err(ThemePackError::UnsupportedSchema(_))
        ));

        let huge = " ".repeat(MAX_THEME_PACK_BYTES + 1);
        assert!(matches!(
            decode_theme_pack_json(&huge),
            Err(ThemePackError::Oversized { .. })
        ));

        let nan_json = encode_theme_pack_json(&ThemePack::default())
            .unwrap()
            .replace("0.850", "NaN")
            .replace("0.880", "NaN");
        assert!(decode_theme_pack_json(&nan_json).is_err());

        // Symlink rejection + snapshot backup test.
        let dir = env::temp_dir().join(format!(
            "niridesk-theme-pack-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.ndtheme");
        let link = dir.join("link.ndtheme");
        export_theme_pack(&ThemePack::default(), &real).unwrap();
        assert!(import_theme_pack(&real).is_ok());

        let snap = snapshot_before_apply(&dir, &ThemePack::default()).unwrap();
        assert!(snap.is_file());

        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(matches!(
            import_theme_pack(&link),
            Err(ThemePackError::SymlinkRejected(_))
        ));
        assert!(matches!(
            export_theme_pack(&ThemePack::default(), &link),
            Err(ThemePackError::SymlinkRejected(_))
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
