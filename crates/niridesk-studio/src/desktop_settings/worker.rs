//! Short-lived GIO worker, invoked with an exact flag and a typed request.
//! No GTK initialization, command interpreter, path search or elevation.
//! Bind the standard private user bus before consulting the dconf backend.

use super::{Issue, Key, Request, State, Value};
use gio::prelude::*;
use glib::{Variant, variant::ToVariant};
use niridesk_sys::{
    fs_safe::{effective_uid, real_uid, transaction::Directory},
    text_sanitize::is_bidi_or_invisible_format,
};
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

fn check_address(runtime: &Path, addr: &str) -> Result<(), Issue> {
    let (address, guid) = addr
        .split_once(",guid=")
        .map_or((addr, None), |(a, g)| (a, Some(g)));
    let path = address.strip_prefix("unix:path=").ok_or(Issue::Offline)?;
    if !runtime.is_absolute()
        || path.as_bytes() != runtime.join("bus").as_os_str().as_encoded_bytes()
        || path.contains([';', ',', '%'])
        || path.chars().any(char::is_control)
        || guid.is_some_and(|g| g.len() != 32 || !g.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(Issue::Offline);
    }
    Ok(())
}

fn session() -> Result<(Directory, gio::DBusConnection), Issue> {
    let uid = effective_uid();
    if uid == 0 || real_uid() != uid {
        return Err(Issue::Backend);
    }
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(Issue::Offline)?);
    let address = env::var("DBUS_SESSION_BUS_ADDRESS").map_err(|_| Issue::Offline)?;
    check_address(&runtime, &address)?;
    let directory = Directory::open(&runtime, uid).map_err(|_| Issue::Offline)?;
    let socket = fs::symlink_metadata(runtime.join("bus")).map_err(|_| Issue::Offline)?;
    if !socket.file_type().is_socket() || socket.uid() != uid {
        return Err(Issue::Offline);
    }
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|_| Issue::Offline)?;
    directory.verify().map_err(|_| Issue::Offline)?;
    if bus.is_closed() || bus.unique_name().is_none() || bus.guid().is_empty() {
        return Err(Issue::Offline);
    }
    Ok((directory, bus))
}

impl Value {
    fn decode(key: Key, v: &Variant) -> Result<Self, Issue> {
        Ok(match key {
            Key::Contrast | Key::Animations => Self::Flag(v.get().ok_or(Issue::Unsupported)?),
            Key::Size => Self::Size(v.get().ok_or(Issue::Unsupported)?),
            Key::TextScale => {
                let scale = v
                    .get::<f64>()
                    .filter(|x| x.is_finite())
                    .ok_or(Issue::Unsupported)?;
                Self::Scale(scale.to_bits())
            }
            _ => {
                let s = v.str().ok_or(Issue::Unsupported)?;
                if s.len() > 512
                    || s.chars().any(|c| {
                        c.is_control()
                            || is_bidi_or_invisible_format(c)
                            || matches!(c, '\u{2028}' | '\u{2029}')
                    })
                {
                    return Err(Issue::Unsupported);
                }
                Self::Name(s.to_owned())
            }
        })
    }

    fn encode(&self) -> Variant {
        match self {
            Self::Name(v) => v.to_variant(),
            Self::Flag(v) => v.to_variant(),
            Self::Size(v) => v.to_variant(),
            Self::Scale(v) => f64::from_bits(*v).to_variant(),
        }
    }
}

struct Property {
    key: Key,
    name: &'static str,
    domain: gio::SettingsSchemaKey,
    settings: gio::Settings,
}

impl Property {
    fn open(
        source: &gio::SettingsSchemaSource,
        backend: &gio::SettingsBackend,
        key: Key,
    ) -> Result<Self, Issue> {
        let schema = source.lookup(key.schema(), true).ok_or(Issue::Missing)?;
        let name = key.name();
        // Missing keys and relocatable schemas must be rejected BEFORE
        // Settings::new_full or schema.key, both fatal on violated preconditions.
        if !schema.has_key(name) {
            return Err(Issue::Missing);
        }
        if schema.path().as_deref() != Some(key.path()) {
            return Err(Issue::Unsupported);
        }
        let domain = schema.key(name);
        if domain.value_type().as_str() != key.signature() {
            return Err(Issue::Unsupported);
        }
        let settings = gio::Settings::new_full(&schema, Some(backend), None);
        Ok(Self {
            key,
            name,
            domain,
            settings,
        })
    }

    fn snapshot(&self, bus: &str) -> Result<State, Issue> {
        let Self {
            key,
            name,
            settings,
            ..
        } = self;
        let decode = |v: Variant| Value::decode(*key, &v);
        Ok(State {
            key: *key,
            bus: bus.to_owned(),
            current: decode(settings.value(name))?,
            default: decode(settings.default_value(name).ok_or(Issue::Unsupported)?)?,
            user: settings.user_value(name).map(decode).transpose()?,
            writable: settings.is_writable(name),
        })
    }

    fn change(
        &self,
        bus: &str,
        prior: &State,
        next: Option<Value>,
        flush: impl FnOnce(),
    ) -> Result<State, Issue> {
        prior.validate(&next)?;
        if prior.user == next {
            return Err(Issue::Changed);
        }
        let encoded = next.as_ref().map(Value::encode);
        if encoded.as_ref().is_some_and(|v| {
            v.type_().as_str() != self.key.signature() || !self.domain.range_check(v)
        }) {
            return Err(Issue::Unsupported);
        }
        // GSettings provides no CAS across other applications. Recheck all
        // observed values immediately before changing this single property.
        // Never roll back blindly if a later read reveals an external writer.
        if &self.snapshot(bus)? != prior {
            return Err(Issue::Changed);
        }
        if let Some(v) = encoded {
            self.settings
                .set_value(self.name, &v)
                .map_err(|_| Issue::Unverified)?;
        } else {
            self.settings.reset(self.name);
        }
        flush();
        let now = self.snapshot(bus).map_err(|_| Issue::Unverified)?;
        if now != prior.expected(next) {
            return Err(Issue::Unverified);
        }
        Ok(now)
    }
}

pub(super) fn execute(request: Request) -> Result<State, Issue> {
    super::check_backend(|name| env::var_os(name))?;
    let key = match &request {
        Request::Inspect(k) => *k,
        Request::Change { prior, .. } => prior.key,
    };
    let (runtime, bus) = session()?;
    let backend = gio::SettingsBackend::default();
    if backend.type_().name() != "DConfSettingsBackend" {
        return Err(Issue::Backend);
    }
    let guid = bus.guid();
    let source = gio::SettingsSchemaSource::default().ok_or(Issue::Missing)?;
    match request {
        Request::Inspect(_) => Property::open(&source, &backend, key)?.snapshot(&guid),
        Request::Change { prior, next } => {
            // Serialize independent Studio windows. No lock directory is
            // created by inspection, by merely opening a page, or by refresh.
            let dir = runtime
                .child("niridesk-desktop-settings".as_ref(), true, true)
                .map_err(|_| Issue::Locked)?;
            let _guard = dir.lock().map_err(|_| Issue::Changed)?;
            if bus.is_closed() || prior.bus != guid.as_str() {
                return Err(Issue::Changed);
            }
            let field = Property::open(&source, &backend, key)?;
            let actual = field.change(&guid, &prior, next, gio::Settings::sync)?;
            if bus.is_closed() {
                return Err(Issue::Unverified);
            }
            Ok(actual)
        }
    }
}

#[cfg(test)]
mod tests;
