//! Synthetic D-Bus server implementations for Stage 3 SNI tray chaos testing.
//!
//! Exports minimal `org.kde.StatusNotifierItem` ([`SyntheticSniItem`]) and
//! `com.canonical.dbusmenu` ([`SyntheticDbusMenu`]) interfaces with real ARGB32 `IconPixmap`
//! buffers so `niridesk-shell`'s tray watcher exercises icon decoding, tooltip handling, and
//! menu layout parsing over an isolated session bus.
//!
//! Does NOT own bus connection orchestration or pruning assertions (`sni_churn.rs`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use zbus::{Array, Dict, OwnedVariant, Signature, Structure, Variant};

pub(super) struct SyntheticSniItem {
    id: String,
    title: String,
    icon_name: String,
    status: String,
    argb_24: Vec<u8>,
    argb_16: Vec<u8>,
    pub(super) activations: Arc<AtomicUsize>,
}

impl SyntheticSniItem {
    pub(super) fn new(index: usize, title: &str, icon_name: &str, color: [u8; 4]) -> Self {
        let make_pixmap = |dim: usize| -> Vec<u8> {
            let mut buf = Vec::with_capacity(dim * dim * 4);
            for y in 0..dim {
                for x in 0..dim {
                    let edge = x == 0 || y == 0 || x + 1 == dim || y + 1 == dim;
                    if edge {
                        buf.extend_from_slice(&[255, 255, 255, 255]);
                    } else {
                        buf.extend_from_slice(&color);
                    }
                }
            }
            buf
        };

        Self {
            id: format!("niridesk-monkey-sni-{index}"),
            title: title.to_string(),
            icon_name: icon_name.to_string(),
            status: if index == 2 {
                "NeedsAttention".to_string()
            } else {
                "Active".to_string()
            },
            argb_24: make_pixmap(24),
            argb_16: make_pixmap(16),
            activations: Arc::new(AtomicUsize::new(0)),
        }
    }
}

pub(super) type SniToolTipTuple = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl SyntheticSniItem {
    #[zbus(property)]
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    #[zbus(property)]
    pub(super) fn title(&self) -> &str {
        &self.title
    }

    #[zbus(property)]
    pub(super) fn status(&self) -> &str {
        &self.status
    }

    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        &self.icon_name
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    pub(super) fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![
            (24, 24, self.argb_24.clone()),
            (16, 16, self.argb_16.clone()),
        ]
    }

    #[zbus(property)]
    fn tool_tip(&self) -> SniToolTipTuple {
        (
            self.icon_name.clone(),
            Vec::new(),
            self.title.clone(),
            String::new(),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    pub(super) fn menu(&self) -> zbus::ObjectPath<'static> {
        // Compile-time constant path; `from_static_str_unchecked` is a safe `const fn` in zbus 6.6.
        zbus::ObjectPath::from_static_str_unchecked("/MenuBar")
    }

    pub(super) fn activate(&self, _x: i32, _y: i32) {
        self.activations.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn secondary_activate(&self, _x: i32, _y: i32) {
        self.activations.fetch_add(1, Ordering::SeqCst);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

pub(super) struct SyntheticDbusMenu {
    pub(super) title: String,
    pub(super) clicks: Arc<AtomicUsize>,
}

pub(super) type SyntheticMenuLayoutReply =
    (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl SyntheticDbusMenu {
    #[zbus(property)]
    pub(super) fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    pub(super) fn status(&self) -> &str {
        "normal"
    }

    pub(super) fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    pub(super) fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> SyntheticMenuLayoutReply {
        let build_leaf = |id: i32, entries: &[(&str, Variant<'static>)]| -> Option<OwnedVariant> {
            let mut props = Dict::new(&Signature::Str, &Signature::Variant);
            for (k, v) in entries {
                let _ = props.append(
                    Variant::from((*k).to_string()),
                    Variant::Variant(Box::new(v.clone())),
                );
            }
            let st = Structure::builder()
                .add_field(id)
                .append_field(Variant::Dict(props))
                .append_field(Variant::Array(Array::new(&Signature::Variant)))
                .build()
                .ok()?;
            OwnedVariant::try_from(Variant::Structure(st)).ok()
        };

        let item_open = build_leaf(
            10,
            &[
                ("label", Variant::from(self.title.clone())),
                ("enabled", Variant::Bool(true)),
                ("visible", Variant::Bool(true)),
            ],
        );
        let item_sep = build_leaf(
            11,
            &[
                ("type", Variant::from("separator".to_string())),
                ("visible", Variant::Bool(true)),
            ],
        );
        let item_quit = build_leaf(
            12,
            &[
                ("label", Variant::from(format!("Quit {}", self.title))),
                ("enabled", Variant::Bool(true)),
                ("visible", Variant::Bool(true)),
            ],
        );

        let leaves = [item_open, item_sep, item_quit]
            .into_iter()
            .flatten()
            .collect();
        (1_u32, (parent_id, HashMap::new(), leaves))
    }

    pub(super) fn event(&self, _id: i32, event_id: &str, _data: OwnedVariant, _timestamp: u32) {
        if event_id == "clicked" {
            self.clicks.fetch_add(1, Ordering::SeqCst);
        }
    }
}
