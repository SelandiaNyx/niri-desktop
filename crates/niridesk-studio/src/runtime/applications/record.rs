//! Single application preference state. A write acquires an exclusive UI
//! lease for this application. Inspections never overwrite a later save.
//! This is independent of cross-process locking and validation in niridesk_sys.

use niridesk_sys::app_preferences::{
    AppPreference as Value, PreferenceError, PreferenceKind as Kind, PreferenceState, UndoStatus,
};
use niridesk_sys::{AppLaunchProfile, GpuLaunchMode};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::Changes;

#[derive(Default)]
pub(crate) struct Settings {
    pub(crate) cpu: Vec<u32>,
    pub(crate) gpu: GpuLaunchMode,
    pub(crate) launch: AppLaunchProfile,
    history: [Option<Result<UndoStatus, PreferenceError>>; 3],
}

fn slot(kind: Kind) -> usize {
    match kind {
        Kind::Cpu => 0,
        Kind::Gpu => 1,
        Kind::Launch => 2,
    }
}

impl Settings {
    fn update(&mut self, kind: Kind, state: Result<PreferenceState, PreferenceError>) {
        self.history[slot(kind)] = Some(state.map(|state| {
            match state.value {
                Value::Cpu(value) => self.cpu = value,
                Value::Gpu(value) => self.gpu = value,
                Value::Launch(value) => self.launch = value,
            }
            state.history
        }));
    }
}

#[derive(Default)]
pub(crate) struct AppRecord {
    values: RefCell<Settings>,
    pub(crate) changed: Changes,
    pub(crate) portal: super::portal::History,
    generation: Cell<u64>,
    writing: Cell<bool>,
}

impl AppRecord {
    pub(super) fn new(values: Settings) -> Self {
        Self {
            values: RefCell::new(values),
            ..Self::default()
        }
    }

    pub(super) fn customized(&self) -> bool {
        let v = self.values.borrow();
        !v.cpu.is_empty() || v.gpu != GpuLaunchMode::Auto || !v.launch.is_default()
    }

    pub(crate) fn history(&self, kind: Kind) -> Option<Result<UndoStatus, PreferenceError>> {
        self.values.borrow().history[slot(kind)].clone()
    }

    pub(crate) fn gpu(&self) -> GpuLaunchMode {
        self.values.borrow().gpu
    }

    pub(crate) fn cpu(&self) -> Vec<u32> {
        self.values.borrow().cpu.clone()
    }

    pub(crate) fn launch(&self) -> AppLaunchProfile {
        self.values.borrow().launch.clone()
    }

    pub(crate) fn current(&self, kind: Kind) -> Value {
        match kind {
            Kind::Gpu => Value::Gpu(self.gpu()),
            Kind::Cpu => Value::Cpu(self.cpu()),
            Kind::Launch => Value::Launch(self.launch()),
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.writing.get()
    }

    fn advance(&self) -> u64 {
        let next = self.generation.get().wrapping_add(1);
        self.generation.set(next);
        next
    }

    pub(crate) fn reading(&self) -> Option<u64> {
        (!self.busy()).then(|| self.advance())
    }

    pub(crate) fn apply_read(
        &self,
        ticket: u64,
        values: impl IntoIterator<Item = (Kind, Result<PreferenceState, PreferenceError>)>,
    ) {
        if self.busy() || self.generation.get() != ticket {
            return;
        }
        self.advance();
        {
            let mut current = self.values.borrow_mut();
            for (kind, state) in values {
                current.update(kind, state);
            }
        }
        self.changed.emit();
    }

    pub(crate) fn begin(self: &Rc<Self>) -> Option<Write> {
        if self.writing.replace(true) {
            return None;
        }
        self.advance();
        self.changed.emit();
        Some(Write(self.clone()))
    }
}

/// Retained by the main-context continuation, so a cancelled worker or a
/// disappearing page releases its lock too. Never capture a GTK widget here.
pub(crate) struct Write(Rc<AppRecord>);

impl Write {
    pub(crate) fn complete(self, kind: Kind, state: Result<PreferenceState, PreferenceError>) {
        self.0.values.borrow_mut().update(kind, state);
    }
}

impl Drop for Write {
    fn drop(&mut self) {
        self.0.writing.set(false);
        self.0.changed.emit();
    }
}
