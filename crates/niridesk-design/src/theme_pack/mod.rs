//! Portable `.ndtheme` shareable theme pack codec with strict validation and symlink-safe I/O.
//!
//! ## Submodules
//! - `schema`: `ThemePack` schema, error taxonomy, slug sanitizer, validation, and AAA resolver.
//! - `codec_io`: RFC 8259 JSON encode/decode and symlink-safe atomic `export`/`import`/`snapshot`.
//! - `json_parser`: zero-dependency strict RFC 8259 recursive-descent parser.
//! - `tests`: round-trip, AAA contrast, adversarial input, and symlink rejection unit tests.

mod codec_io;
mod json_parser;
mod schema;
#[cfg(test)]
mod tests;

pub use self::codec_io::{
    decode_theme_pack_json, encode_theme_pack_json, export_theme_pack, import_theme_pack,
    snapshot_before_apply,
};
pub use self::schema::{
    MAX_THEME_PACK_BYTES, THEME_PACK_SCHEMA_VERSION, ThemePack, ThemePackError,
    default_theme_packs_dir, resolve_theme_pack, theme_pack_slug, validate_theme_pack,
};
