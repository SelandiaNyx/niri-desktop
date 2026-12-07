use selandia_studio::{APP_ID, STUDIO_DOMAINS, linked_adwaita_version};

fn main() {
    let (maj, min, mic) = linked_adwaita_version();
    println!(
        "{APP_ID} foundation ready (libadwaita {maj}.{min}.{mic}, {} domains)",
        STUDIO_DOMAINS.len()
    );
}
