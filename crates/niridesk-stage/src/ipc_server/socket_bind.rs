//! Synchronous Stage adapter for the shared owner-only Unix listener. Stage
//! keeps its NDJSON ping and stores the pre-publication inode for shutdown.
//! A full backlog or a slow peer cannot stall the display loop.

use niridesk_fs::sockets::{BindPolicy, BoundSocket, bind_owner_socket};
use std::io::Write;
use std::path::Path;

pub(super) fn bind_private_listener(socket_path: &Path) -> Result<BoundSocket, String> {
    bind_owner_socket(socket_path, BindPolicy::RecoverStale, |stream| {
        // Best-effort courtesy ping. A successful connection already proves
        // liveness. No reply is needed before declining a second bind.
        let _ = stream.write_all(b"{\"type\":\"ping\"}\n");
    })
    .map_err(|e| format!("cannot bind IPC socket '{}': {e}", socket_path.display()))
}
