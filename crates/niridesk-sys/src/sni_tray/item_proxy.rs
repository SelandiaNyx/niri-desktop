//! `StatusNotifierItem` (`org.kde`/`org.freedesktop`) state models and async `zbus` client.
//!
//! Queries properties, pixmaps, tooltips, and owner PID/process name with bounded 250ms–1.5s timeouts.

mod owner;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use zbus::{Connection, OwnedVariant, Proxy};

use super::dbusmenu::DbusMenuClient;
use super::icon_decode::{
    SniIconPixmap, extract_sni_pixmap_array, extract_sni_tooltip, owned_variant_to_bool,
    owned_variant_to_string, select_best_sni_pixmap, split_registered_sni_id,
};
use super::proc_identity::{resolve_process_name_from_proc_in, strip_simple_html_tags};
use super::{
    DBUS_CALL_TIMEOUT, DBUS_GET_ALL_TIMEOUT, MAX_SERVICE_ADDRESS_BYTES, MAX_TRAY_CATEGORY_CHARS,
    MAX_TRAY_ID_CHARS, MAX_TRAY_LABEL_CHARS, MAX_TRAY_TITLE_CHARS, MAX_TRAY_TOOLTIP_CHARS,
    OWNER_PID_QUERY_TIMEOUT, SNI_ITEM_FDO_INTERFACE, SNI_ITEM_KDE_INTERFACE, SniError,
    call_dbus_with_timeout, is_dbus_timeout_error, is_dbus_unknown_method_or_iface,
    is_disallowed_control_or_bidi, sanitize_icon_theme_name, sanitize_multiline_text,
    sanitize_single_line_text, sanitize_sni_icon_name, sanitize_sni_icon_theme_path,
    validate_dbus_target,
};

// ============================================================================
// 4. `SniItemClient` (`org.kde.StatusNotifierItem` / `org.freedesktop.StatusNotifierItem`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniItemStatus {
    Passive,
    Active,
    NeedsAttention,
}

impl SniItemStatus {
    pub fn from_dbus(s: &str) -> Self {
        match s.trim() {
            "Passive" | "passive" => Self::Passive,
            "NeedsAttention" | "needsattention" | "NeedsAttentionStatus" => Self::NeedsAttention,
            _ => Self::Active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniItemCategory {
    ApplicationStatus,
    Communications,
    SystemServices,
    Hardware,
    Other(String),
}

impl SniItemCategory {
    pub fn from_dbus(s: &str) -> Self {
        match s.trim() {
            "" | "ApplicationStatus" => Self::ApplicationStatus,
            "Communications" => Self::Communications,
            "SystemServices" => Self::SystemServices,
            "Hardware" => Self::Hardware,
            other => Self::Other(sanitize_single_line_text(other, MAX_TRAY_CATEGORY_CHARS)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniScrollOrientation {
    Vertical,
    Horizontal,
}

impl SniScrollOrientation {
    pub const fn as_dbus_str(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniToolTip {
    pub icon_name: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniItemSnapshot {
    /// Action address. Pinned watcher snapshots use the unique sender plus the object path.
    pub registered_id: String,
    /// Original service address from registration, retained for display and live owner checks.
    pub bus_name: String,
    pub object_path: String,
    pub interface_name: String,
    pub id: String,
    pub title: String,
    pub status: SniItemStatus,
    pub category: SniItemCategory,
    pub icon_name: String,
    pub icon_theme_path: Option<String>,
    pub icon_pixmap: Option<SniIconPixmap>,
    #[serde(default)]
    pub label: Option<String>,
    pub overlay_icon_name: Option<String>,
    pub attention_icon_name: Option<String>,
    pub tooltip: Option<SniToolTip>,
    pub item_is_menu: bool,
    pub menu_path: Option<String>,
    /// Unix PID owning the D-Bus connection (`GetConnectionUnixProcessID`), when resolvable.
    #[serde(default)]
    pub owner_pid: Option<u32>,
    /// Best-effort human-meaningful process name resolved from `/proc/<pid>` (`comm`/`cmdline`/`exe`).
    #[serde(default)]
    pub process_name: Option<String>,
}

impl SniItemSnapshot {
    /// Best human-readable tooltip text combining `tooltip.title`, `tooltip.description`, or `title`.
    pub fn effective_tooltip_text(&self) -> String {
        if let Some(ref tt) = self.tooltip {
            let t = sanitize_single_line_text(&tt.title, MAX_TRAY_TITLE_CHARS);
            let d = sanitize_multiline_text(
                &strip_simple_html_tags(&tt.description),
                MAX_TRAY_TOOLTIP_CHARS,
            );
            if !t.is_empty() && !d.is_empty() && d != t {
                return format!("{t}\n{d}");
            }
            if !t.is_empty() {
                return t;
            }
            if !d.is_empty() {
                return d;
            }
        }
        let title = sanitize_single_line_text(&self.title, MAX_TRAY_TITLE_CHARS);
        if !title.is_empty() {
            return title;
        }
        sanitize_single_line_text(&self.id, MAX_TRAY_ID_CHARS)
    }
}


#[derive(Clone)]
pub struct SniItemClient {
    conn: Connection,
    registered_id: String,
    bus_name: String,
    object_path: String,
}

impl SniItemClient {
    pub fn new(
        conn: Connection,
        bus_name: impl Into<String>,
        object_path: impl Into<String>,
    ) -> Result<Self, SniError> {
        let bus_name = bus_name.into();
        let object_path = object_path.into();
        if !validate_dbus_target(&bus_name, &object_path) {
            return Err(SniError::InvalidServiceAddress(format!(
                "{bus_name}{object_path}"
            )));
        }
        let registered_id = format!("{bus_name}{object_path}");
        Ok(Self {
            conn,
            registered_id,
            bus_name,
            object_path,
        })
    }

    pub fn from_registered_id(conn: Connection, registered_id: &str) -> Result<Self, SniError> {
        let (bus_name, object_path) = split_registered_sni_id(registered_id)?;
        Self::new(conn, bus_name, object_path)
    }

    pub fn bus_name(&self) -> &str {
        &self.bus_name
    }

    pub fn object_path(&self) -> &str {
        &self.object_path
    }

    async fn detect_interface_and_props(
        &self,
    ) -> Result<(String, HashMap<String, OwnedVariant>), SniError> {
        let props_proxy = Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.object_path.as_str(),
            "org.freedesktop.DBus.Properties",
        )
        .await?;

        for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
            match call_dbus_with_timeout(
                props_proxy.call::<_, _, HashMap<String, OwnedVariant>>("GetAll", &(iface,)),
                DBUS_GET_ALL_TIMEOUT,
                "Properties.GetAll",
            )
            .await
            {
                Ok(map) if !map.is_empty() => return Ok((iface.to_string(), map)),
                Err(err) if is_dbus_timeout_error(&err) => return Err(err),
                _ => {}
            }
        }

        // Concurrent per-property fallback for tray items whose D-Bus toolkit rejects `GetAll`.
        let fallback_target = std::sync::Arc::new((
            self.conn.clone(),
            self.bus_name.clone(),
            self.object_path.clone(),
        ));
        for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
            let mut set = JoinSet::new();
            for &key in &[
                "Id",
                "Title",
                "Status",
                "Category",
                "IconName",
                "IconThemePath",
                "IconPixmap",
                "XAyatanaLabel",
                "OverlayIconName",
                "AttentionIconName",
                "ToolTip",
                "ItemIsMenu",
                "Menu",
            ] {
                let target = fallback_target.clone();
                set.spawn(async move {
                    let proxy = Proxy::new(
                        &target.0,
                        target.1.as_str(),
                        target.2.as_str(),
                        "org.freedesktop.DBus.Properties",
                    )
                    .await
                    .ok()?;
                    let val = tokio::time::timeout(
                        Duration::from_millis(400),
                        proxy.call::<_, _, OwnedVariant>("Get", &(iface, key)),
                    )
                    .await
                    .ok()?
                    .ok()?;
                    Some((key, val))
                });
            }
            let mut map = HashMap::new();
            while let Some(res) = set.join_next().await {
                if let Ok(Some((key, val))) = res {
                    map.insert(key.to_string(), val);
                }
            }
            if !map.is_empty() {
                return Ok((iface.to_string(), map));
            }
        }

        Err(SniError::Fdo(zbus::fdo::Error::UnknownInterface(format!(
            "no StatusNotifierItem interface on {}",
            self.registered_id
        ))))
    }

    async fn resolve_owner_pid(&self) -> Option<u32> {
        tokio::time::timeout(OWNER_PID_QUERY_TIMEOUT, async {
            let dbus_proxy = Proxy::new(
                &self.conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .await
            .ok()?;
            let pid: u32 = dbus_proxy
                .call("GetConnectionUnixProcessID", &(self.bus_name.as_str(),))
                .await
                .ok()?;
            (pid > 0).then_some(pid)
        })
        .await
        .ok()
        .flatten()
    }

    /// Query all standard `StatusNotifierItem` properties and decode `IconPixmap` into RGBA8 + Cairo BGRA8.
    pub async fn query_snapshot(&self, preferred_icon_px: u32) -> Result<SniItemSnapshot, SniError> {
        self.snapshot_named(preferred_icon_px, &self.bus_name).await
    }

    pub(super) async fn snapshot_named(
        &self,
        preferred_icon_px: u32,
        registered_name: &str,
    ) -> Result<SniItemSnapshot, SniError> {
        let (interface_name, props) = self.detect_interface_and_props().await?;
        let owner_pid = self.resolve_owner_pid().await;
        let process_name =
            owner_pid.and_then(|pid| resolve_process_name_from_proc_in(Path::new("/proc"), pid));

        let id = props
            .get("Id")
            .and_then(owned_variant_to_string)
            .map(|s| sanitize_single_line_text(&s, MAX_TRAY_ID_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| registered_name.to_owned());
        let title = props
            .get("Title")
            .and_then(owned_variant_to_string)
            .map(|s| sanitize_single_line_text(&s, MAX_TRAY_TITLE_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.clone());
        let status = props
            .get("Status")
            .and_then(owned_variant_to_string)
            .map(|s| SniItemStatus::from_dbus(&s))
            .unwrap_or(SniItemStatus::Active);
        let category = props
            .get("Category")
            .and_then(owned_variant_to_string)
            .map(|s| SniItemCategory::from_dbus(&s))
            .unwrap_or(SniItemCategory::ApplicationStatus);
        let icon_name = props
            .get("IconName")
            .and_then(owned_variant_to_string)
            .map(|s| sanitize_sni_icon_name(&s))
            .unwrap_or_default();
        let icon_theme_path = props
            .get("IconThemePath")
            .and_then(owned_variant_to_string)
            .and_then(|s| sanitize_sni_icon_theme_path(&s));
        let overlay_icon_name = props
            .get("OverlayIconName")
            .and_then(owned_variant_to_string)
            .and_then(|s| sanitize_icon_theme_name(s.trim()));
        let attention_icon_name = props
            .get("AttentionIconName")
            .and_then(owned_variant_to_string)
            .map(|s| sanitize_sni_icon_name(&s))
            .filter(|s| !s.is_empty());

        let icon_pixmap = props
            .get("IconPixmap")
            .and_then(extract_sni_pixmap_array)
            .and_then(|arr| select_best_sni_pixmap(&arr, preferred_icon_px));
        let label = props
            .get("XAyatanaLabel")
            .and_then(owned_variant_to_string)
            .map(|s| sanitize_single_line_text(&s, MAX_TRAY_LABEL_CHARS))
            .filter(|s| !s.is_empty());

        let tooltip = props.get("ToolTip").and_then(extract_sni_tooltip);
        let item_is_menu = props
            .get("ItemIsMenu")
            .and_then(owned_variant_to_bool)
            .unwrap_or(false);
        let menu_path = props
            .get("Menu")
            .and_then(owned_variant_to_string)
            .filter(|p| {
                !p.is_empty()
                    && p != "/"
                    && p.len() <= MAX_SERVICE_ADDRESS_BYTES
                    && !p.chars().any(is_disallowed_control_or_bidi)
                    && zbus::ObjectPath::try_from(p.as_str()).is_ok()
            });

        Ok(SniItemSnapshot {
            registered_id: self.registered_id.clone(),
            bus_name: registered_name.to_owned(),
            object_path: self.object_path.clone(),
            interface_name,
            id,
            title,
            status,
            category,
            icon_name,
            icon_theme_path,
            icon_pixmap,
            label,
            overlay_icon_name,
            attention_icon_name,
            tooltip,
            item_is_menu,
            menu_path,
            owner_pid,
            process_name,
        })
    }

    async fn call_item_method<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> Result<(), SniError> {
        let kde_proxy = Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.object_path.as_str(),
            SNI_ITEM_KDE_INTERFACE,
        )
        .await?;
        match call_dbus_with_timeout(
            kde_proxy.call::<_, _, ()>(method, body),
            DBUS_CALL_TIMEOUT,
            method,
        )
        .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_dbus_unknown_method_or_iface(&err) => {
                let fdo_proxy = Proxy::new(
                    &self.conn,
                    self.bus_name.as_str(),
                    self.object_path.as_str(),
                    SNI_ITEM_FDO_INTERFACE,
                )
                .await?;
                call_dbus_with_timeout(
                    fdo_proxy.call::<_, _, ()>(method, body),
                    DBUS_CALL_TIMEOUT,
                    method,
                )
                .await
            }
            Err(err) => Err(err),
        }
    }

    /// Primary left-click activation (`Activate(x, y)`).
    pub async fn activate(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("Activate", &(x, y)).await
    }

    /// Middle-click activation (`SecondaryActivate(x, y)`).
    pub async fn secondary_activate(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("SecondaryActivate", &(x, y)).await
    }

    /// Right-click fallback menu request (`ContextMenu(x, y)`) when the app provides no `Menu` object path.
    pub async fn context_menu(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("ContextMenu", &(x, y)).await
    }

    /// Scroll wheel interaction (`Scroll(delta, orientation)`).
    pub async fn scroll(
        &self,
        delta: i32,
        orientation: SniScrollOrientation,
    ) -> Result<(), SniError> {
        self.call_item_method("Scroll", &(delta, orientation.as_dbus_str()))
            .await
    }

    /// Construct a `DbusMenuClient` when this item exposes a valid `Menu` object path.
    pub fn menu_client(&self, menu_object_path: &str) -> Result<DbusMenuClient, SniError> {
        DbusMenuClient::new(self.conn.clone(), self.bus_name.clone(), menu_object_path)
    }
}

