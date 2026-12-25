//! Public DTOs and metadata-only category classification for `clipboard_entries`.
//!
//! Keeps [`ClipboardRow`], [`ClipboardSummary`], and [`ClipboardCategory`] decoupled from SQLite
//! I/O so callers and filter predicates never hydrate binary `payload` BLOBs just to classify
//! items. Does NOT execute database queries or read external blob files.

use serde::{Deserialize, Serialize};

use crate::db::hash_and_media::is_safe_http_url;

/// Full clipboard row including the hydrated binary `payload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardRow {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload: Vec<u8>,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardRow {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }
}

/// Lightweight clipboard row summary excluding the binary `payload` BLOB for fast UI lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSummary {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload_len: usize,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardSummary {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }

    /// Return `true` when this summary represents an `image/*` clipboard entry.
    pub fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }

    /// Return `true` when this summary represents a single-line `http://` or `https://` URL.
    pub fn is_link(&self) -> bool {
        !self.is_image()
            && self
                .text_preview
                .as_deref()
                .is_some_and(is_safe_http_url)
    }

    /// Return `true` when this summary matches `category`.
    pub fn matches_category(&self, category: ClipboardCategory) -> bool {
        category.matches_summary(self)
    }
}

/// Fast category filter for Omni-Ray Clipboard 2.0 history views.
///
/// Categorization uses metadata only (`mime_type`, `pinned`, `text_preview`) so filtering
/// never hydrates binary `payload` BLOBs from SQLite or disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipboardCategory {
    #[default]
    All,
    Pinned,
    Text,
    Links,
    Images,
}

impl ClipboardCategory {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Pinned,
        Self::Text,
        Self::Links,
        Self::Images,
    ];

    /// Return `true` when `summary` belongs in this category filter.
    pub fn matches_summary(self, summary: &ClipboardSummary) -> bool {
        match self {
            Self::All => true,
            Self::Pinned => summary.pinned,
            Self::Images => summary.is_image(),
            Self::Links => summary.is_link(),
            Self::Text => {
                !summary.is_image()
                    && !summary.is_link()
                    && (summary.mime_type.starts_with("text/") || summary.text_preview.is_some())
            }
        }
    }
}
