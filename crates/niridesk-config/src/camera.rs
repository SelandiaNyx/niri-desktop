//! The camera card and raw editor share exactly one kmod fragment. No arbitrary
//! install command, module name or path may pass this contract. Ownership is the
//! complete published payload, never just a comment or the existence of a file.

pub const PATH: &str = "/etc/modprobe.d/98-niridesk-camera-block.conf";
pub const MAX_BYTES: usize = 4096;
/// This is the exact legacy Studio payload, including its final newline.
pub const BLOCK: &str = "# Managed by NiriDesk Studio Domain 4 — Camera Privacy Shield\nblacklist uvcvideo\ninstall uvcvideo /bin/false\n";
/// Keep an inert, reversible file when lifting an existing rule. Only a verified
/// first-creation undo can remove the file through the privileged writer.
pub const INACTIVE: &str = "# Managed by NiriDesk Studio Domain 4 — Camera Privacy Shield\n# No restriction set by NiriDesk.\n";

pub fn owned(text: &str) -> bool {
    matches!(text, BLOCK | INACTIVE)
}

pub(crate) fn validate(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    if [before, after].into_iter().flatten().all(owned) {
        Ok(())
    } else {
        Err("unrecognized USB camera policy".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SystemTarget::CameraBlock as RULE;

    #[test]
    fn only_exact_published_pairs_and_their_inverses() {
        for before in [None, Some(BLOCK), Some(INACTIVE)] {
            for after in [Some(BLOCK), Some(INACTIVE)] {
                RULE.validate(before, after).unwrap();
                RULE.validate(after, before).unwrap();
            }
        }
        assert!(RULE.validate(None, None).is_err());
        for bad in [
            "",
            "blacklist uvcvideo\n",
            BLOCK.trim_end(),
            &format!("{BLOCK}# local rule\n"),
            &BLOCK.replace("/bin/false", "/bin/true"),
            &format!("{INACTIVE}install x /bin/false\n"),
        ] {
            assert!(RULE.validate(None, Some(bad)).is_err());
            assert!(RULE.validate(Some(bad), Some(BLOCK)).is_err());
            assert!(RULE.validate(Some(bad), None).is_err());
        }
    }
}
