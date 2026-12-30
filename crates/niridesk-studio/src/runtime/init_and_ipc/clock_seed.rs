//! Initialize the clock picker before the full TZif catalog arrives.
//! A copied /etc/localtime has no proven zone name. A picker's fallback
//! must never become an override or overwrite the system's unknown state.

pub(super) fn prepare(
    system: &str,
    saved: &str,
    sync: bool,
    installed: impl Fn(&str) -> bool,
) -> (bool, String, Vec<String>) {
    // Use a single candidate list so a tzdata update cannot produce
    // a different validation decision for the preview and shell snapshot.
    let saved = saved.trim_matches(' ');
    let mut options: Vec<String> = Vec::with_capacity(3);
    for zone in [system, saved, "UTC"] {
        if !zone.is_empty() && !options.iter().any(|known| known == zone) && installed(zone) {
            options.push(zone.to_owned());
        }
    }
    let selected = options.iter().find(|name| *name == saved);
    let follow_system = sync || selected.is_none();
    let candidate = selected
        .or_else(|| options.first())
        .cloned()
        .unwrap_or_default();
    (follow_system, candidate, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unnamed_host_has_a_picker_candidate_without_installing_an_override() {
        for saved in ["", " UTC\n", "UTC\u{202e}", "Missing/Zone"] {
            let seed = prepare("", saved, false, |zone| zone == "UTC");
            assert_eq!(seed, (true, "UTC".into(), vec!["UTC".into()]));
        }
        assert_eq!(
            prepare("", "UTC", false, |_| false),
            (true, String::new(), vec![])
        );
    }

    #[test]
    fn keep_dormant_clock_selection_separate_from_system_time() {
        let installed = |name: &str| matches!(name, "Etc/GMT" | "UTC");
        for sync in [false, true] {
            let seed = prepare("UTC", " Etc/GMT ", sync, installed);
            assert_eq!(
                seed,
                (sync, "Etc/GMT".into(), vec!["UTC".into(), "Etc/GMT".into()])
            );
        }
        let seed = prepare("Etc/GMT", "Missing/Zone", false, installed);
        assert!(seed.0);
        assert_eq!(seed.1, "Etc/GMT");
    }
}
