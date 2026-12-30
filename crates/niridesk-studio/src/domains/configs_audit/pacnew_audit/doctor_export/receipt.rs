//! Accept only the requested location and the controller's exact published
//! inode. A later replacement, missing file or unsupported reply has an
//! uncertain outcome. Never read, remove, retry or overwrite a disputed file.

use super::*;
const SCHEMA: &str = "niridesk.doctor.v2";

#[derive(Deserialize)]
struct Metadata {
    schema: String,
    receipt: Receipt,
    report: Report,
}

#[derive(Deserialize)]
struct Receipt {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

#[derive(Deserialize)]
struct Report {
    journal: JournalReply,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum JournalReply {
    Skipped,
    Unavailable,
    NoVisibleEntries,
    Counted {
        limit: u16,
        emergency: u16,
        alert: u16,
        critical: u16,
        error: u16,
        warning: u16,
    },
}

impl JournalReply {
    fn validate(self, requested: bool) -> Result<Journal, Issue> {
        match self {
            Self::Skipped if !requested => Ok(Journal::Skipped),
            Self::Unavailable if requested => Ok(Journal::Unavailable),
            Self::NoVisibleEntries if requested => Ok(Journal::NoVisibleEntries),
            Self::Counted {
                limit,
                emergency,
                alert,
                critical,
                error,
                warning,
            } if requested && limit == JOURNAL_LIMIT => {
                let total: u32 = [emergency, alert, critical, error, warning]
                    .into_iter()
                    .map(u32::from)
                    .sum();
                if total > 0 && total <= u32::from(limit) {
                    return Ok(Journal::Counted(total as u16));
                }
                Err(Issue::Unverified)
            }
            _ => Err(Issue::Unverified),
        }
    }
}

pub(super) fn failure(raw: &[u8]) -> Issue {
    #[derive(Deserialize)]
    struct Failure {
        schema: String,
        error: String,
    }
    let Ok(reply) = serde_json::from_slice::<Failure>(raw) else {
        return Issue::Unverified;
    };
    if reply.schema != SCHEMA {
        return Issue::Unverified;
    }
    match reply.error.as_str() {
        "invalid_name" => Issue::Name,
        "folder" => Issue::Folder,
        "occupied" => Issue::Occupied,
        "changed" => Issue::Changed,
        "prepare" => Issue::Prepare,
        _ => Issue::Unverified,
    }
}

/// Parse the stable subset shared with older consumers. A well-formed
/// summary alone is insufficient to claim the selected file was created.
pub(super) fn read_summary(raw: &[u8]) -> Result<DoctorBundleSummary, Issue> {
    #[derive(Deserialize)]
    struct Envelope {
        bundle: DoctorBundleSummary,
    }
    let summary = serde_json::from_slice::<Envelope>(raw)
        .map_err(|_| Issue::Unverified)?
        .bundle;
    if !safe_text(&summary.path) {
        return Err(Issue::Unverified);
    }
    Ok(summary)
}

pub(super) fn verified(
    raw: &[u8],
    dir: &Directory,
    path: &Path,
    requested: bool,
) -> Result<Saved, Issue> {
    let summary = read_summary(raw)?;
    let metadata: Metadata = serde_json::from_slice(raw).map_err(|_| Issue::Unverified)?;
    if metadata.schema != SCHEMA
        || Some(summary.path.as_str()) != path.to_str()
        || summary.entries != 9
        || !(1..=4 * 1024 * 1024).contains(&summary.bytes)
    {
        return Err(Issue::Unverified);
    }
    let journal = metadata.report.journal.validate(requested)?;
    dir.verify().map_err(|_| Issue::Unverified)?;
    let file = std::fs::symlink_metadata(path).map_err(|_| Issue::Unverified)?;
    let expected = metadata.receipt;
    if !file.is_file()
        || file.nlink() != 1
        || file.mode() & 0o7777 != 0o600
        || file.uid() != fs_safe::effective_uid()
        || file.len() != summary.bytes
        || (file.dev(), file.ino()) != (expected.dev, expected.ino)
        || (file.mtime(), file.mtime_nsec()) != expected.mtime
        || (file.ctime(), file.ctime_nsec()) != expected.ctime
    {
        return Err(Issue::Unverified);
    }
    dir.verify().map_err(|_| Issue::Unverified)?;
    Ok(Saved { summary, journal })
}
