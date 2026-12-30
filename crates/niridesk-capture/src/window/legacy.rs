//! Older Niri instances can isolate a window by ID, but their screenshot
//! action *always* copies to the clipboard. Only use that action for an
//! image-copy request. Never read the clipboard or give the compositor a
//! user filename to overwrite. A private memfd receives a separate PNG.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

use niridesk_wayland::MAX_SCREENCOPY_BYTES;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify;

use super::niri::Target;
use crate::CaptureError as Error;
use crate::child_group::{anonymous_file, seal};
use crate::output::{png_bytes_to_surface, validate_scan_png};

pub(super) async fn by_id(
    target: &mut Target,
    copy: bool,
    cursor: bool,
) -> Result<cairo::ImageSurface, Error> {
    if !copy {
        return Err(Error::WindowCopyRequired);
    }

    let file = anonymous_file("window-png")?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
    let notify = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)
        .map_err(io::Error::from)?;
    let watch = inotify::add_watch(
        &notify,
        path.as_str(),
        inotify::WatchFlags::CLOSE_WRITE | inotify::WatchFlags::ONESHOT,
    )
    .map_err(io::Error::from)?;
    target.direct(&path, cursor).await?;

    // Handled only acknowledges dispatch. A protected or closed window
    // may yield no image at all. The compositor encodes on another thread;
    // wait for the writer to close the exact inode, never poll a user path.
    let mut fds = [PollFd::new(&notify, PollFlags::IN)];
    let limit = Timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };
    if poll(&mut fds, Some(&limit)).map_err(io::Error::from)? != 1 {
        return Err(Error::WindowUnavailable);
    }
    let mut scratch = [MaybeUninit::uninit(); 128];
    let mut reader = inotify::Reader::new(&notify, &mut scratch);
    let event = reader.next().map_err(io::Error::from)?;
    if event.wd() != watch || !event.events().contains(inotify::ReadFlags::CLOSE_WRITE) {
        return Err(Error::WindowUnavailable);
    }
    seal(&file)?;
    let len = usize::try_from(file.metadata()?.len()).map_err(|_| Error::WindowUnavailable)?;
    if !(33..=MAX_SCREENCOPY_BYTES).contains(&len) {
        return Err(Error::WindowUnavailable);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(io::Error::other)?;
    bytes.resize(len, 0);
    file.read_exact_at(&mut bytes, 0)?;
    validate_scan_png(&bytes)?;
    png_bytes_to_surface(&bytes)
}
