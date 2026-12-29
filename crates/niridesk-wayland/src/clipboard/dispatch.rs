//! `wayland_client::Dispatch` implementations for `ClipboardWaylandState`.
//!
//! - **What this file owns**: Registry binding (`wl_seat`, `ext_data_control_manager_v1`,
//!   `zwlr_data_control_manager_v1`), `delegate_noop!` declarations, and device/offer/source
//!   event handlers for both `ext-data-control-v1` and `zwlr-data-control-v1`.
//! - **Explicitly does NOT touch**: Never performs blocking pipe reads or spawns background threads
//!   directly (delegates sends to `pipe_io::spawn_async_pipe_sender`).

use std::os::fd::AsFd;

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child};

use crate::official::ext_data_control_v1::{
    ext_data_control_device_v1::{
        self, EVT_DATA_OFFER_OPCODE as EXT_DATA_OFFER_OPCODE, ExtDataControlDeviceV1,
    },
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use crate::wlr::zwlr_data_control_v1::{
    zwlr_data_control_device_v1::{
        self, EVT_DATA_OFFER_OPCODE as ZWLR_DATA_OFFER_OPCODE, ZwlrDataControlDeviceV1,
    },
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use super::publication::should_skip_selection_common;
use super::engine::{
    ActiveSource, ClipboardWaylandState, handle_device_finished, push_pending_receive,
    register_data_offer,
};
use super::pipe_io::{create_nonblocking_pipe, spawn_async_pipe_sender};
use super::protocol_mime::{
    ClipboardEvent, is_secret_selection, record_offer_mime, select_preferred_mime,
};

impl Dispatch<wl_registry::WlRegistry, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(8),
                        qh,
                        (),
                    ));
                }
                "ext_data_control_manager_v1" if state.ext_manager.is_none() => {
                    state.ext_manager = Some(registry.bind::<ExtDataControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_data_control_manager_v1" if state.zwlr_manager.is_none() => {
                    state.zwlr_manager = Some(registry.bind::<ZwlrDataControlManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(ClipboardWaylandState: ignore wl_seat::WlSeat);
delegate_noop!(ClipboardWaylandState: ExtDataControlManagerV1);
delegate_noop!(ClipboardWaylandState: ZwlrDataControlManagerV1);

impl Dispatch<ExtDataControlDeviceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                register_data_offer(&mut state.offer_mimes, id.id());
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                if let Some(prev) = state.current_ext_offer.take() {
                    state.offer_mimes.remove(&prev.id());
                    prev.destroy();
                }
                let Some(offer) = id else {
                    state.publication = None;
                    state.pending_own_echo_tokens.clear();
                    state.events.push(ClipboardEvent::Cleared);
                    return;
                };

                let mimes = state
                    .offer_mimes
                    .remove(&offer.id())
                    .unwrap_or_default();

                if should_skip_selection_common(state, &mimes) {
                    state.current_ext_offer = Some(offer);
                    return;
                }

                if is_secret_selection(&mimes, None) {
                    tracing::debug!("ignoring secret selection advertising x-kde-passwordManagerHint");
                    offer.destroy();
                    state.events.push(ClipboardEvent::SecretIgnored);
                    return;
                }

                if let Some((kind, chosen_mime)) = select_preferred_mime(&mimes)
                    && let Ok((read_fd, write_fd)) = create_nonblocking_pipe()
                {
                    offer.receive(chosen_mime.clone(), write_fd.as_fd());
                    drop(write_fd);
                    push_pending_receive(state, kind, chosen_mime, read_fd);
                }
                state.current_ext_offer = Some(offer);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.offer_mimes.remove(&offer.id());
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                handle_device_finished(state);
            }
            _ => {}
        }
    }

    event_created_child!(ClipboardWaylandState, ExtDataControlDeviceV1, [
        EXT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            record_offer_mime(&mut state.offer_mimes, offer.id(), mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some((ActiveSource::Ext(active), pub_sel)) = &state.active_source
                    && active.id() == source.id()
                {
                    spawn_async_pipe_sender(fd, mime_type, pub_sel.clone());
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                source.destroy();
                if let Some((ActiveSource::Ext(active), _)) = &state.active_source
                    && active.id() == source.id()
                {
                    state.publication = None;
                    state.active_source = None;
                    state.pending_own_echo_tokens.clear();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                register_data_offer(&mut state.offer_mimes, id.id());
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                if let Some(prev) = state.current_zwlr_offer.take() {
                    state.offer_mimes.remove(&prev.id());
                    prev.destroy();
                }
                let Some(offer) = id else {
                    state.publication = None;
                    state.pending_own_echo_tokens.clear();
                    state.events.push(ClipboardEvent::Cleared);
                    return;
                };

                let mimes = state
                    .offer_mimes
                    .remove(&offer.id())
                    .unwrap_or_default();

                if should_skip_selection_common(state, &mimes) {
                    state.current_zwlr_offer = Some(offer);
                    return;
                }

                if is_secret_selection(&mimes, None) {
                    tracing::debug!("ignoring secret zwlr selection advertising x-kde-passwordManagerHint");
                    offer.destroy();
                    state.events.push(ClipboardEvent::SecretIgnored);
                    return;
                }

                if let Some((kind, chosen_mime)) = select_preferred_mime(&mimes)
                    && let Ok((read_fd, write_fd)) = create_nonblocking_pipe()
                {
                    offer.receive(chosen_mime.clone(), write_fd.as_fd());
                    drop(write_fd);
                    push_pending_receive(state, kind, chosen_mime, read_fd);
                }
                state.current_zwlr_offer = Some(offer);
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.offer_mimes.remove(&offer.id());
                offer.destroy();
            }
            zwlr_data_control_device_v1::Event::Finished => {
                handle_device_finished(state);
            }
            _ => {}
        }
    }

    event_created_child!(ClipboardWaylandState, ZwlrDataControlDeviceV1, [
        ZWLR_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            record_offer_mime(&mut state.offer_mimes, offer.id(), mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for ClipboardWaylandState {
    fn event(
        state: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                if let Some((ActiveSource::Zwlr(active), pub_sel)) = &state.active_source
                    && active.id() == source.id()
                {
                    spawn_async_pipe_sender(fd, mime_type, pub_sel.clone());
                }
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                source.destroy();
                if let Some((ActiveSource::Zwlr(active), _)) = &state.active_source
                    && active.id() == source.id()
                {
                    state.publication = None;
                    state.active_source = None;
                    state.pending_own_echo_tokens.clear();
                }
            }
            _ => {}
        }
    }
}
