//! Bind the recording to a single source. A window requires one explicitly
//! authorized window stream. Screen and connector use the original Wayland
//! global. No selection may fall back to a screen rectangle or another output.

use super::{RecordArgs, RecordTargetArg, STOP, pipewire, portal, transport};
use crate::error::CaptureError;
use crate::niri_snap::{SnapSolver, SnapTargetKind};
use niridesk_wayland::{OutputInfo, ScreencopyClient};
use std::os::fd::AsFd;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

pub(super) struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub(super) enum Source {
    Screen(Box<Screen>),
    Picker(Box<Picker>),
}

impl Source {
    pub fn new(args: &RecordArgs, managed: bool) -> Result<Self, CaptureError> {
        match &args.target {
            RecordTargetArg::FocusedWindow | RecordTargetArg::Portal => {
                Picker::open(args, managed).map(Box::new).map(Self::Picker)
            }
            RecordTargetArg::Screen => Screen::open(None, args.show_cursor)
                .map(Box::new)
                .map(Self::Screen),
            RecordTargetArg::Output(name) => Screen::open(Some(name), args.show_cursor)
                .map(Box::new)
                .map(Self::Screen),
        }
    }

    pub fn next(&mut self) -> Result<Option<&Frame>, CaptureError> {
        match self {
            Self::Screen(screen) => screen.next(),
            Self::Picker(picker) => picker.next(),
        }
    }

    pub fn wait(&mut self, time: Duration) -> Result<bool, CaptureError> {
        match self {
            Self::Screen(_) => {
                std::thread::sleep(time);
                Ok(true)
            }
            Self::Picker(picker) => picker.read(time.as_millis().clamp(1, 20) as u8),
        }
    }
}

fn output_id(outputs: &[OutputInfo], target: Option<&str>) -> Option<u32> {
    let mut matches = outputs
        .iter()
        .filter(|o| target.is_none_or(|name| name == o.name));
    let id = matches.next()?.global_name;
    matches.next().is_none().then_some(id)
}

pub(super) struct Screen {
    client: ScreencopyClient,
    name: Option<String>,
    id: u32,
    cursor: bool,
    frame: Option<Frame>,
}

impl Screen {
    fn open(requested: Option<&String>, cursor: bool) -> Result<Self, CaptureError> {
        let client = ScreencopyClient::connect()?;
        let outputs = client.outputs();
        let name = requested.cloned().or_else(|| {
            if outputs.len() == 1 {
                return None;
            }
            SnapSolver::snapshot_live(&outputs)
                .targets
                .into_iter()
                .find(|t| t.kind == SnapTargetKind::Output && t.is_focused)
                .and_then(|t| t.output_name)
        });
        // A single unnamed output is unambiguous. If focus is unavailable
        // among several outputs, ask for an explicit target instead.
        let id = output_id(&outputs, name.as_deref()).ok_or_else(|| {
            CaptureError::CommandFailed("select a single available display".into())
        })?;
        Ok(Self {
            client,
            name,
            id,
            cursor,
            frame: None,
        })
    }

    fn same_output(&self) -> bool {
        output_id(&self.client.outputs(), self.name.as_deref()) == Some(self.id)
    }

    fn next(&mut self) -> Result<Option<&Frame>, CaptureError> {
        if !self.same_output() {
            return Ok(None);
        }
        let captured = self
            .client
            .capture_output(self.name.as_deref(), self.cursor);
        // Hotplug events can be dispatched while waiting for the frame.
        // Never publish this frame if its original global disappeared.
        if !self.same_output() {
            return Ok(None);
        }
        let frame = captured?;
        self.frame = Some(Frame {
            width: frame.width,
            height: frame.height,
            pixels: frame.to_bgra(),
        });
        Ok(self.frame.as_ref())
    }
}

fn stopped(managed: bool) -> Result<bool, CaptureError> {
    Ok(STOP.load(Ordering::Relaxed) || (managed && !transport::owner_connected()?))
}

pub(super) struct Picker {
    stream: pipewire::Stream,
    session: portal::PortalScreenCastSession,
    runtime: Runtime,
    managed: bool,
}

impl Picker {
    fn open(args: &RecordArgs, managed: bool) -> Result<Self, CaptureError> {
        if !pipewire::available() {
            return Err(CaptureError::CommandFailed("PipeWire unavailable".into()));
        }
        if stopped(managed)? {
            return Err(CaptureError::Cancelled);
        }
        // Keep one executor worker alive through encoding, so Session.Closed
        // and owner changes are observed even between first and last frame.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let window_only = matches!(args.target, RecordTargetArg::FocusedWindow);
        let session = runtime.block_on(async {
            tokio::select! {
                result=portal::request_scoped(args.show_cursor,window_only)=>result,
                result=async {
                    loop{
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        if stopped(managed)?{return Err(CaptureError::Cancelled);}
                    }
                }=>result,
            }
        })?;
        let open = || {
            let [source] = session.streams.as_slice() else {
                return Err(CaptureError::Cancelled);
            };
            if stopped(managed)? || session.ended() {
                return Err(CaptureError::Cancelled);
            }
            let fd = session.pipewire_fd.as_fd().try_clone_to_owned()?;
            pipewire::Stream::new(fd, source, args.fps)
        };
        let stream = match open() {
            Ok(s) => s,
            Err(e) => {
                runtime.block_on(session.close());
                return Err(e);
            }
        };
        let mut this = Self {
            stream,
            session,
            runtime,
            managed,
        };
        let limit = Instant::now() + Duration::from_secs(5);
        while this.stream.current().is_none() {
            if Instant::now() >= limit || !this.read(20)? {
                return Err(CaptureError::CommandFailed(
                    "no authorized video frame".into(),
                ));
            }
        }
        Ok(this)
    }

    fn read(&mut self, ms: u8) -> Result<bool, CaptureError> {
        if stopped(self.managed)? || self.session.ended() {
            return Ok(false);
        }
        Ok(self.stream.poll(ms) && !self.session.ended() && !stopped(self.managed)?)
    }

    fn next(&mut self) -> Result<Option<&Frame>, CaptureError> {
        if !self.read(0)? {
            return Ok(None);
        }
        Ok(self.stream.current())
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.runtime.block_on(self.session.close());
    }
}
