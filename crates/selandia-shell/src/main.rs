use selandia_shell::{APP_ID, ShellConfig, linked_toolkit_versions};

fn main() {
    let cfg = ShellConfig::default();
    let (gmaj, gmin, gmic, lmaj, lmin, lmic) = linked_toolkit_versions();
    println!(
        "{APP_ID} foundation ready (GTK {gmaj}.{gmin}.{gmic}, gtk4-layer-shell {lmaj}.{lmin}.{lmic}, socket={})",
        cfg.ipc_socket.display()
    );
}
