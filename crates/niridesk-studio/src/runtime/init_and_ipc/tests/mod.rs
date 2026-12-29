//! Startup and IPC checks in private fixtures. Application palette
//! subscriptions are tested by the publication worker and its consumers.
use super::{StudioInitialData, StudioRuntime};
use niridesk_sys::{NiriLogicalOutput, NiriOutput};
use std::future::Future;

mod ipc_and_state;

#[test]
fn init_and_ipc_compile_time_invariants() {
    const { assert!(std::mem::size_of::<StudioInitialData>() > 0) };
    const { assert!(std::mem::size_of::<StudioRuntime>() > 0) };
    assert_clone_and_send::<StudioInitialData>();
}

fn mk_output(name: &str, scale: Option<f64>) -> NiriOutput {
    NiriOutput {
        name: name.to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: Vec::new(),
        current_mode: None,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: scale.map(|s| NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: s,
            transform: "normal".to_string(),
        }),
    }
}

fn assert_send_static_future<F: Future<Output = StudioInitialData> + Send + 'static>(_f: &F) {}

fn assert_clone_and_send<T: Clone + Send>() {}
