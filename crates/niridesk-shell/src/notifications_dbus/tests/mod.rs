//! Unit tests for `org.freedesktop.Notifications` urgency normalization, markup/Bidi
//! sanitization, input/timeout bounds, and overflow-safe `image-data` validation.
//!
//! - **Owns**: Shared test fixtures (`CANONICAL_17_BIDI`, `make_image_hint`) and submodule wiring
//!   for `parsing_and_actions` and `store_and_security`.
//! - **Does NOT own**: Live session-bus integration tests (covered by `niridesk-ctl monkey`).
//! - **Safety**: Pure in-memory tests; never connects to host D-Bus or writes outside memory.

mod parsing_and_actions;
mod store_and_security;

use std::collections::HashMap;

use zbus::wire::{Array, Structure};
use zbus::{OwnedVariant, Signature, Variant};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn make_image_hint(
    width: i32,
    height: i32,
    rowstride: i32,
    has_alpha: bool,
    bps: i32,
    channels: i32,
    bytes: &[u8],
) -> HashMap<String, OwnedVariant> {
    let mut arr = Array::new(&Signature::U8);
    for &b in bytes {
        arr.append(Variant::U8(b)).unwrap();
    }
    let st = Structure::builder()
        .add_field(width)
        .add_field(height)
        .add_field(rowstride)
        .add_field(has_alpha)
        .add_field(bps)
        .add_field(channels)
        .append_field(Variant::Array(arr))
        .build()
        .unwrap();
    let mut m = HashMap::new();
    m.insert(
        "image-data".to_string(),
        OwnedVariant::try_from(Variant::Structure(st)).unwrap(),
    );
    m
}
