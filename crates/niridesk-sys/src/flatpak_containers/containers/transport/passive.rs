//! Validate the previously approved local endpoint without a CLI run or
//! socket connection. Scheduling and undo never activate Docker, initialise
//! Podman storage, or follow a different saved or environment-selected route.

use super::*;
use rustix::fs::{Access, AtFlags, CWD, accessat};

impl Source {
    pub(in super::super) fn still_local(&self) -> bool {
        let Ok((_, binary)) = command(self.runtime()) else {
            return false;
        };
        if self.binary != binary {
            return false;
        }
        match &self.route {
            Route::Docker { path, node, owner } => {
                let (Ok(context), Ok(host)) = (
                    override_value("DOCKER_CONTEXT"),
                    override_value("DOCKER_HOST"),
                ) else {
                    return false;
                };
                let user = user_docker_path();
                let selected = docker_path(
                    context.as_deref(),
                    host.as_deref(),
                    user.as_deref(),
                    Path::new("/run/docker.sock").try_exists().unwrap_or(true),
                );
                selected.as_ref().ok() == Some(path)
                    && socket(path, *owner).as_ref().ok() == Some(node)
                    && accessat(CWD, path, Access::WRITE_OK, AtFlags::empty()).is_ok()
            }
            Route::Podman { storage, node } => {
                matches!(override_value("CONTAINER_CONNECTION"), Ok(None))
                    && matches!(override_value("CONTAINER_HOST"), Ok(None))
                    && fs::canonicalize(storage).as_ref().ok() == Some(storage)
                    && storage_stamp(storage).as_ref().ok() == Some(node)
            }
        }
    }
}
