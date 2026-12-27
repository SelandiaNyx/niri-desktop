//! Canonical RFC 8259 JSON encoding/decoding and symlink-safe atomic filesystem I/O
//! (`export_theme_pack`, `snapshot_before_apply`, `import_theme_pack`) for `.ndtheme` packs.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::color_field::DynamicVariant;
use crate::tokens::{ColorMode, CornerProfile, is_bidi_format_char};

use super::json_parser::{JsonParser, JsonValue};
use super::schema::{
    MAX_THEME_PACK_BYTES, THEME_PACK_SCHEMA_VERSION, ThemePack, ThemePackError, validate_theme_pack,
};

/// Linux `O_NOFOLLOW` open flag so kernel refuses trailing symlinks without TOCTOU races.
const O_NOFOLLOW: i32 = 0o400_000;

static PACK_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    if schema_version
        .chars()
        .any(|c| c.is_control() || is_bidi_format_char(c))
        || schema_version.trim() != THEME_PACK_SCHEMA_VERSION
    {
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
