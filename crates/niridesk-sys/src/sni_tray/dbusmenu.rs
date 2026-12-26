//! Recursive `com.canonical.dbusmenu` layout parser (depth-bounded) and async `DbusMenuClient`.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedVariant, Proxy, Structure, Variant};

use super::icon_decode::{
    extract_string_variant_map, variant_to_bool, variant_to_i32, variant_to_string,
};
use super::{
    DBUS_CALL_TIMEOUT, DBUSMENU_INTERFACE, DBUSMENU_LAYOUT_PROPERTIES, MAX_MENU_DISPOSITION_CHARS,
    MAX_MENU_LABEL_CHARS, MAX_MENU_PROPS_ENTRIES, MAX_MENU_RECURSION_DEPTH, MAX_MENU_TOTAL_NODES,
    SniError, call_dbus_with_timeout, is_dbus_unknown_method, sanitize_icon_theme_name,
    sanitize_single_line_text, validate_dbus_target,
};

// ============================================================================
// 5. `com.canonical.dbusmenu` Recursive Layout Parser & Event Client
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayMenuToggleType {
    #[default]
    None,
    Checkmark,
    Radio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenuNode {
    pub id: i32,
    /// Raw DBusMenu label (may contain `_` mnemonic markers).
    pub raw_label: String,
    /// Display label with single `_` mnemonics stripped (`"__"` -> `"_"`).
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub is_separator: bool,
    pub toggle_type: TrayMenuToggleType,
    /// `Some(true)` when checked, `Some(false)` when unchecked, `None` when indeterminate / not toggleable.
    pub toggle_state: Option<bool>,
    pub has_submenu: bool,
    pub icon_name: Option<String>,
    pub disposition: Option<String>,
    pub children: Vec<TrayMenuNode>,
}

/// Strip DBusMenu / GTK single-underscore mnemonic markers while collapsing `"__"` to `"_"`.
pub fn strip_dbusmenu_mnemonic(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if chars.peek() == Some(&'_') {
                let _ = chars.next();
                out.push('_');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Recursively parse a `com.canonical.dbusmenu.GetLayout` `(ia{sv}av)` `Variant` or `OwnedVariant`
/// into a strongly typed `TrayMenuNode` tree.
pub fn parse_dbusmenu_layout_variant(val: &Variant<'_>) -> Result<TrayMenuNode, SniError> {
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES;
    parse_dbusmenu_node_inner(val, 0, &mut remaining_nodes).ok_or_else(|| {
        SniError::MalformedMenuLayout("expected (ia{sv}av) DBusMenu structure".into())
    })
}

pub fn parse_dbusmenu_layout_owned(val: &OwnedVariant) -> Result<TrayMenuNode, SniError> {
    parse_dbusmenu_layout_variant(val)
}

pub(super) fn unwrap_variant<'a>(mut v: &'a Variant<'a>) -> &'a Variant<'a> {
    for _ in 0..8 {
        match v {
            Variant::Variant(inner) => v = inner.as_ref(),
            _ => break,
        }
    }
    v
}

fn parse_dbusmenu_node_inner(
    raw: &Variant<'_>,
    depth: usize,
    remaining_nodes: &mut usize,
) -> Option<TrayMenuNode> {
    if depth > MAX_MENU_RECURSION_DEPTH || *remaining_nodes == 0 {
        return None;
    }
    let unwrapped = unwrap_variant(raw);
    let Variant::Structure(structure) = unwrapped else {
        return None;
    };
    parse_dbusmenu_structure_bounded(structure, depth, remaining_nodes)
}

pub fn parse_dbusmenu_structure(structure: &Structure<'_>, depth: usize) -> Option<TrayMenuNode> {
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES;
    parse_dbusmenu_structure_bounded(structure, depth, &mut remaining_nodes)
}

fn parse_dbusmenu_structure_bounded(
    structure: &Structure<'_>,
    depth: usize,
    remaining_nodes: &mut usize,
) -> Option<TrayMenuNode> {
    if depth > MAX_MENU_RECURSION_DEPTH || *remaining_nodes == 0 {
        return None;
    }
    let fields = structure.fields();
    if fields.len() != 3 {
        return None;
    }

    let id = variant_to_i32(&fields[0])?;
    *remaining_nodes -= 1;
    let props = extract_string_variant_map(&fields[1]);

    let mut children = Vec::new();
    let child_field = unwrap_variant(&fields[2]);
    if let Variant::Array(arr) = child_field {
        for elem in arr.inner().iter().take(MAX_MENU_TOTAL_NODES) {
            if *remaining_nodes == 0 {
                break;
            }
            if let Some(child_node) = parse_dbusmenu_node_inner(elem, depth + 1, remaining_nodes) {
                children.push(child_node);
            }
        }
    }

    Some(build_tray_menu_node_from_props(id, &props, children))
}

pub(super) fn parse_dbusmenu_top_tuple(
    id: i32,
    raw_props: &HashMap<String, OwnedVariant>,
    raw_children: &[OwnedVariant],
) -> TrayMenuNode {
    let mut props: HashMap<String, &Variant<'_>> =
        HashMap::with_capacity(raw_props.len().min(MAX_MENU_PROPS_ENTRIES));
    for (k, v) in raw_props.iter().take(MAX_MENU_PROPS_ENTRIES) {
        props.insert(k.clone(), unwrap_variant(v));
    }
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES.saturating_sub(1);
    let mut children = Vec::new();
    for elem in raw_children.iter().take(MAX_MENU_TOTAL_NODES) {
        if remaining_nodes == 0 {
            break;
        }
        if let Some(child_node) = parse_dbusmenu_node_inner(elem, 1, &mut remaining_nodes) {
            children.push(child_node);
        }
    }
    build_tray_menu_node_from_props(id, &props, children)
}

fn build_tray_menu_node_from_props(
    id: i32,
    props: &HashMap<String, &Variant<'_>>,
    children: Vec<TrayMenuNode>,
) -> TrayMenuNode {
    let raw_label = props
        .get("label")
        .and_then(|v| variant_to_string(v))
        .map(|s| sanitize_single_line_text(&s, MAX_MENU_LABEL_CHARS))
        .unwrap_or_default();
    let label = strip_dbusmenu_mnemonic(&raw_label);
    let enabled = props
        .get("enabled")
        .and_then(|v| variant_to_bool(v))
        .unwrap_or(true);
    let visible = props
        .get("visible")
        .and_then(|v| variant_to_bool(v))
        .unwrap_or(true);
    let item_type = props
        .get("type")
        .and_then(|v| variant_to_string(v))
        .unwrap_or_else(|| "standard".to_string());
    let is_separator = item_type == "separator";

    let toggle_type = match props
        .get("toggle-type")
        .and_then(|v| variant_to_string(v))
        .as_deref()
    {
        Some("checkmark") => TrayMenuToggleType::Checkmark,
        Some("radio") => TrayMenuToggleType::Radio,
        _ => TrayMenuToggleType::None,
    };

    let toggle_state = match props.get("toggle-state").and_then(|v| variant_to_i32(v)) {
        Some(1) => Some(true),
        Some(0) => Some(false),
        _ => None,
    };

    let children_display = props
        .get("children-display")
        .and_then(|v| variant_to_string(v))
        .unwrap_or_default();
    let icon_name = props
        .get("icon-name")
        .and_then(|v| variant_to_string(v))
        .and_then(|s| sanitize_icon_theme_name(s.trim()));
    let disposition = props
        .get("disposition")
        .and_then(|v| variant_to_string(v))
        .map(|s| sanitize_single_line_text(&s, MAX_MENU_DISPOSITION_CHARS))
        .filter(|s| !s.is_empty());

    let has_submenu = children_display == "submenu" || !children.is_empty();

    TrayMenuNode {
        id,
        raw_label,
        label,
        enabled,
        visible,
        is_separator,
        toggle_type,
        toggle_state,
        has_submenu,
        icon_name,
        disposition,
        children,
    }
}

/// Async client for `com.canonical.dbusmenu` context menus exported by SNI tray items.
#[derive(Clone)]
pub struct DbusMenuClient {
    conn: Connection,
    bus_name: String,
    menu_path: String,
}

impl DbusMenuClient {
    pub fn new(
        conn: Connection,
        bus_name: impl Into<String>,
        menu_path: impl Into<String>,
    ) -> Result<Self, SniError> {
        let bus_name = bus_name.into();
        let menu_path = menu_path.into();
        if !validate_dbus_target(&bus_name, &menu_path) {
            return Err(SniError::InvalidServiceAddress(format!(
                "{bus_name}{menu_path}"
            )));
        }
        Ok(Self {
            conn,
            bus_name,
            menu_path,
        })
    }

    async fn proxy(&self) -> Result<Proxy<'_>, SniError> {
        Ok(Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.menu_path.as_str(),
            DBUSMENU_INTERFACE,
        )
        .await?)
    }

    /// Notify the application that submenu `id` (`0` for root) is about to open (`AboutToShow(id)`).
    pub async fn about_to_show(&self, id: i32) -> Result<bool, SniError> {
        let proxy = self.proxy().await?;
        match call_dbus_with_timeout(
            proxy.call::<_, _, bool>("AboutToShow", &(id,)),
            DBUS_CALL_TIMEOUT,
            "DBusMenu.AboutToShow",
        )
        .await
        {
            Ok(need_update) => Ok(need_update),
            // Some minimal DBusMenu servers omit `AboutToShow`; treat as non-fatal `false`.
            Err(err) if is_dbus_unknown_method(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Fetch the menu tree `(revision, root_node)` via
    /// `GetLayout(parent_id, recursion_depth, DBUSMENU_LAYOUT_PROPERTIES)`.
    pub async fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
    ) -> Result<(u32, TrayMenuNode), SniError> {
        let max_depth = MAX_MENU_RECURSION_DEPTH as i32;
        let bounded_depth = if recursion_depth < 0 || recursion_depth > max_depth {
            max_depth
        } else {
            recursion_depth
        };
        let proxy = self.proxy().await?;
        let msg = call_dbus_with_timeout(
            proxy.call_method(
                "GetLayout",
                &(parent_id, bounded_depth, DBUSMENU_LAYOUT_PROPERTIES),
            ),
            DBUS_CALL_TIMEOUT,
            "DBusMenu.GetLayout",
        )
        .await?;

        // Standard Canonical DBusMenu return signature: `u(ia{sv}av)`
        if let Ok((revision, (root_id, root_props, root_children))) = msg
            .body()
            .deserialize::<(u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>))>()
        {
            let root = parse_dbusmenu_top_tuple(root_id, &root_props, &root_children);
            return Ok((revision, root));
        }

        // Fallback if an implementation wraps the root tuple in a Variant `uv`
        let (revision, raw_variant): (u32, OwnedVariant) = msg.body().deserialize()?;
        let root = parse_dbusmenu_layout_owned(&raw_variant)?;
        Ok((revision, root))
    }

    /// Prepare and fetch the full menu tree (`AboutToShow(0)` followed by `GetLayout(0, -1, ...)`).
    pub async fn fetch_full_menu(&self) -> Result<(u32, TrayMenuNode), SniError> {
        let _ = self.about_to_show(0).await;
        self.get_layout(0, -1).await
    }

    /// Dispatch a DBusMenu interaction event (`"clicked"`, `"opened"`, `"closed"`, `"hovered"`).
    pub async fn send_event(
        &self,
        id: i32,
        event_id: &str,
        timestamp: Option<u32>,
    ) -> Result<(), SniError> {
        let proxy = self.proxy().await?;
        let ts = timestamp.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0)
        });
        let data = Variant::I32(0);
        call_dbus_with_timeout(
            proxy.call::<_, _, ()>("Event", &(id, event_id, data, ts)),
            DBUS_CALL_TIMEOUT,
            "DBusMenu.Event",
        )
        .await?;
        Ok(())
    }

    /// Convenience helper invoking `Event(id, "clicked", 0, now)`.
    pub async fn click_item(&self, id: i32) -> Result<(), SniError> {
        self.send_event(id, "clicked", None).await
    }
}

