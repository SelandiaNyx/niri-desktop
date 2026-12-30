//! Local-only protocol and transaction tests. All positive operations run
//! through synthetic Unix listeners, with no host scheduler or documents.

mod codec;
mod fixture;
mod jobs;
mod model;
mod queue;

use super::*;
use fixture::Fixture;
use model::*;
