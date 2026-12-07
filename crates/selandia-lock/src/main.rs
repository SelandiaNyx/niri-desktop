use selandia_lock::{current_unix_username, resolve_pam_service, session_lock_protocol_name};

fn main() {
    let user = current_unix_username().unwrap_or_else(|| "unknown".to_string());
    let pam_service = resolve_pam_service();
    println!(
        "selandia-lock foundation ready (protocol={}, pam_service={pam_service}, user={user})",
        session_lock_protocol_name()
    );
}
