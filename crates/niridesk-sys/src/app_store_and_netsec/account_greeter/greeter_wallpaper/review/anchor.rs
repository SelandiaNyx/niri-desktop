//! Anchor a possibly absent XDG state tree at its closest trusted user
//! ancestor. A preview never creates it. New private directories appear
//! only after confirmation. Refuse a moved ancestor or an injected link.

use super::{Directory, ErrorKind, Issue, Path, PathBuf, effective_uid};

#[derive(Clone)]
pub(super) struct Anchor {
    base: PathBuf,
    id: (u64, u64),
}

impl Anchor {
    pub(super) fn new(path: &Path) -> Result<Self, Issue> {
        for base in path.ancestors() {
            match Directory::open(base, effective_uid()) {
                Ok(dir) => {
                    return Ok(Self {
                        base: base.to_owned(),
                        id: dir.identity().map_err(|_| Issue::History)?,
                    });
                }
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                _ => break,
            }
        }
        Err(Issue::History)
    }

    pub(super) fn pin(&self) -> Result<Directory, Issue> {
        let root = Directory::open(&self.base, effective_uid()).map_err(|_| Issue::Changed)?;
        if root.identity().ok() != Some(self.id) {
            return Err(Issue::Changed);
        }
        Ok(root)
    }

    pub(super) fn open(&self, path: &Path, create: bool) -> Result<Directory, Issue> {
        let mut dir = self.pin()?;
        for part in path
            .strip_prefix(&self.base)
            .map_err(|_| Issue::Changed)?
            .iter()
        {
            dir = dir.child(part, create, true).map_err(|_| Issue::History)?;
        }
        Ok(dir)
    }
}
