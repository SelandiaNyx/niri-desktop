//! Synthetic BlueZ endpoint with shared ObjectManager state. Record the
//! exact object and argument, and let tests inject an outside mutation
//! between dispatch and readback. No service activation or real adapter.

use super::{ADAPTER, DEVICE, NAME, Objects, Stop, mock::*};
use std::sync::{Arc, Mutex, MutexGuard};
use zbus::{
    Connection, OwnedObjectPath, fdo,
    message::{Flags, Header},
};

#[derive(Debug, PartialEq)]
pub(super) enum Event {
    Power(bool),
    Trust(bool),
    Connect,
    Disconnect,
    Pair,
    Forget(String),
    Start(String),
    Stop(String),
}

pub(super) struct Model {
    pub data: Objects,
    pub events: Vec<Event>,
    pub stop: Option<Stop>,
    pub deny: bool,
    pub cross: bool,
    pub short: bool,
    pub reconnect: bool,
    pub preserve: bool,
    pub delay: bool,
    pub lost: bool,
    pub refuse_stop: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            data: objects(),
            events: vec![],
            stop: None,
            deny: false,
            cross: false,
            short: false,
            reconnect: false,
            preserve: false,
            delay: false,
            lost: false,
            refuse_stop: false,
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Fixture(Arc<Mutex<Model>>);

impl Fixture {
    pub(super) fn state(&self) -> MutexGuard<'_, Model> {
        self.0.lock().unwrap()
    }

    pub(super) fn reset(&self) {
        *self.state() = Model::default();
    }

    pub(super) async fn serve(&self, socket: &str) -> Connection {
        let connection = zbus::connection::Builder::address(socket)
            .serve_at("/", Manager(self.clone()))
            .serve_at(A, Radio(self.clone()))
            .serve_at(PEER, Peripheral(self.clone()))
            .build()
            .await
            .unwrap();
        connection.request_name(NAME).await.unwrap();
        connection
    }
}

struct Manager(Fixture);
struct Radio(Fixture);
struct Peripheral(Fixture);

fn caller(header: &Header<'_>) -> String {
    assert!(header.primary().flags().contains(Flags::NO_AUTO_START));
    assert!(header.destination().unwrap().as_str().starts_with(':'));
    header.sender().unwrap().as_str().to_owned()
}

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(&self, #[zbus(header)] header: Header<'_>) -> Objects {
        let _ = caller(&header);
        let mut state = self.0.state();
        let mut reply = state.data.clone();
        if state.delay
            && state
                .events
                .last()
                .is_some_and(|event| matches!(event, Event::Start(_)))
        {
            change(&mut reply, A, "Discovering", false.into());
            state.delay = false;
        }
        reply
    }
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl Radio {
    #[zbus(property)]
    fn powered(&self) -> bool {
        bool::try_from(&self.0.state().data[&path(A)][ADAPTER]["Powered"]).unwrap()
    }

    #[zbus(property)]
    fn set_powered(&mut self, enabled: bool) {
        let mut state = self.0.state();
        state.events.push(Event::Power(enabled));
        change(&mut state.data, A, "Powered", enabled.into());
        if enabled && state.reconnect {
            change(&mut state.data, PEER, "Connected", true.into());
        }
    }

    fn remove_device(&self, target: OwnedObjectPath, #[zbus(header)] header: Header<'_>) {
        let _ = caller(&header);
        let mut state = self.0.state();
        state.events.push(Event::Forget(target.to_string()));
        let previous = state.data.remove(&target).unwrap();
        if state.cross {
            state.data.insert(path(SECOND), previous);
        }
    }

    fn start_discovery(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let mut state = self.0.state();
        state.events.push(Event::Start(caller(&header)));
        if state.deny {
            return Err(fdo::Error::AccessDenied("private detail".into()));
        }
        change(&mut state.data, A, "Discovering", true.into());
        change(&mut state.data, PEER, "RSSI", (-42_i16).into());
        if state.short {
            change(&mut state.data, PEER, "Adapter", object(B));
        }
        if let Some(stop) = state.stop.take() {
            stop.stop();
        }
        if state.lost {
            return Err(fdo::Error::NoReply("unknown".into()));
        }
        Ok(())
    }

    fn stop_discovery(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let mut state = self.0.state();
        state.events.push(Event::Stop(caller(&header)));
        if state.refuse_stop {
            return Err(fdo::Error::Failed("object went away".into()));
        }
        if !state.preserve {
            change(&mut state.data, A, "Discovering", false.into());
        }
        state
            .data
            .get_mut(&path(PEER))
            .unwrap()
            .get_mut(DEVICE)
            .unwrap()
            .remove("RSSI");
        Ok(())
    }
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Peripheral {
    #[zbus(property)]
    fn trusted(&self) -> bool {
        bool::try_from(&self.0.state().data[&path(PEER)][DEVICE]["Trusted"]).unwrap()
    }

    #[zbus(property)]
    fn set_trusted(&mut self, trust: bool) {
        let mut state = self.0.state();
        state.events.push(Event::Trust(trust));
        change(&mut state.data, PEER, "Trusted", trust.into());
        if state.cross {
            change(&mut state.data, PEER, "Connected", true.into());
        }
    }

    fn connect(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let _ = caller(&header);
        let mut state = self.0.state();
        state.events.push(Event::Connect);
        if state.deny {
            return Err(fdo::Error::AccessDenied("private detail".into()));
        }
        change(&mut state.data, PEER, "Connected", true.into());
        if state.cross {
            change(&mut state.data, PEER, "Trusted", true.into());
        }
        if state.lost {
            return Err(fdo::Error::NoReply("unknown".into()));
        }
        Ok(())
    }

    fn disconnect(&self, #[zbus(header)] header: Header<'_>) {
        let _ = caller(&header);
        let mut state = self.0.state();
        state.events.push(Event::Disconnect);
        change(&mut state.data, PEER, "Connected", false.into());
    }

    fn pair(&self, #[zbus(header)] header: Header<'_>) {
        let _ = caller(&header);
        let mut state = self.0.state();
        state.events.push(Event::Pair);
        for key in ["Connected", "Paired", "Bonded"] {
            change(&mut state.data, PEER, key, true.into());
        }
        if state.cross {
            change(&mut state.data, PEER, "Trusted", true.into());
        }
    }
}
