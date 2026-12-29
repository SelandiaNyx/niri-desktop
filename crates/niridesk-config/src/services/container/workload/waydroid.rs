//! Query only the bus daemon for the Waydroid manager name. Never
//! activate the Android manager, inspect its session dictionary or assume
//! an empty dictionary proves that a detached LXC has already stopped.

use super::{Endpoint, Monitor, Reason, Result};
use serde::Deserialize;

const NAME: &str = "id.waydro.Container";
const BUS: &str = "org.freedesktop.DBus";
const PATH: &str = "/org/freedesktop/DBus";

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "type")]
    signature: String,
    data: [bool; 1],
}

pub(super) fn absent(io: &mut impl Monitor) -> Result<String> {
    let args = [
        "--system",
        "--auto-start=no",
        "--allow-interactive-authorization=no",
        "--no-pager",
        "--timeout=1s",
        "--json=short",
        "call",
        BUS,
        PATH,
        BUS,
        "NameHasOwner",
        "s",
        NAME,
    ];
    let text = io.query(Endpoint::Bus, &args)?;
    if text.len() > 1024 {
        return Err(Reason::Unavailable);
    }
    let reply: Reply = serde_json::from_str(&text).map_err(|_| Reason::Unavailable)?;
    if reply.signature != "b" {
        return Err(Reason::Unavailable);
    }
    if reply.data[0] {
        return Err(Reason::Alternative);
    }
    Ok(String::new())
}
