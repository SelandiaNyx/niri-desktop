//! Review a single raw KDL edit, including changes to the include list.
//! A damaged selected file may be replaced. All other files come from the
//! same owned installation, never the rest of a checkout or the live home.
//! Both newly referenced and detached files remain pinned through commit.

use super::effects::Effects;
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    niri::includes::{self, CONFIG, Installation, MAX_ALL, MAX_DEPTH, MAX_FILES},
    system_ops::{TempStageDir, create_unique_stage_dir},
};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

#[derive(PartialEq, Eq)]
pub(crate) struct Graph {
    root: Installation,
    target: PathBuf,
    // The target bytes and metadata already belong to ConfigDocument.
    peers: BTreeMap<PathBuf, Option<Snapshot>>,
    pub(super) active: bool,
    pub(super) effects: Effects,
}

struct Capture<'a> {
    graph: Graph,
    replacement: Option<&'a str>,
    visited_target: bool,
    remaining: usize,
    repair: bool,
}

impl Graph {
    /// Readable, malformed documents still have a repair path. If the
    /// selected file cannot be parsed, capture the remainder of the graph
    /// without trusting *any* references from the broken file. Never use
    /// this relaxed read to stage a proposed save or its inverse.
    pub(crate) fn before(config: &Path, file: &Path, text: Option<&str>) -> io::Result<Self> {
        Self::capture(config, file, text, false).or_else(|_| {
            let mut graph = Self::capture(config, file, None, true)?;
            graph.effects.incomplete = true;
            Ok(graph)
        })
    }

    pub(super) fn after(config: &Path, file: &Path, text: Option<&str>) -> io::Result<Self> {
        Self::capture(config, file, text, false)
    }

    fn capture(config: &Path, file: &Path, text: Option<&str>, repair: bool) -> io::Result<Self> {
        let root = Installation::open(config)?;
        let relative = file
            .strip_prefix(config.parent().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let target = includes::relative(relative.to_str().ok_or_else(invalid)?)?.to_owned();
        let graph = Self {
            root,
            target,
            peers: BTreeMap::new(),
            active: false,
            effects: Effects::default(),
        };
        let mut state = Capture {
            graph,
            replacement: text,
            visited_target: false,
            remaining: MAX_ALL,
            repair,
        };
        state.visit(Path::new(CONFIG), false, 0, true)?;
        if !state.visited_target {
            // A dormant module is a separate validation root. Nothing in
            // it may trigger a live reload or masquerade as active output.
            state.visit(relative, true, 0, false)?;
        }
        state.graph.verify()?;
        Ok(state.graph)
    }

    pub(super) fn installed(&self) -> PathBuf {
        self.root.root().join(&self.target)
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        self.root.verify()?;
        for (path, expected) in &self.peers {
            if self.read_peer(path)?.as_ref() != expected.as_ref() {
                return Err(ErrorKind::AlreadyExists.into());
            }
        }
        self.root.verify()
    }

    fn read_peer(&self, rel: &Path) -> io::Result<Option<Snapshot>> {
        // Optional children under a missing directory are genuinely
        // absent. An alias, mounted subtree or unreadable source is not.
        match includes::read(self.root.root(), rel) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            other => other,
        }
    }

    pub(super) fn target(&self) -> &Path {
        &self.target
    }

    pub(super) fn stage(&self, proposal: Option<&str>) -> io::Result<TempStageDir> {
        let stage = create_unique_stage_dir("niridesk-editor-kdl")?;
        let root = Directory::open(&stage.0, effective_uid())?;
        root.require_private()?;
        let write = |path: &Path, bytes: &[u8]| -> io::Result<()> {
            let mut folder = root.reopen()?;
            for part in path.parent().ok_or_else(invalid)?.iter() {
                folder = folder.child(part, true, true)?;
            }
            folder.create_private(path.file_name().ok_or_else(invalid)?, bytes)
        };
        for (path, image) in &self.peers {
            if let Some(image) = image {
                write(path, &image.data)?;
            }
        }
        if let Some(text) = proposal {
            write(&self.target, text.as_bytes())?;
        }
        Ok(stage)
    }
}

impl Capture<'_> {
    /// Walk in compositor order so reordering two includes which contain
    /// different output rules cannot be hidden by sorting the paths.
    fn visit(&mut self, path: &Path, optional: bool, depth: usize, active: bool) -> io::Result<()> {
        if depth > MAX_DEPTH || self.graph.peers.len() >= MAX_FILES - 1 {
            return Err(invalid());
        }
        let target = path == self.graph.target;
        let source;
        let text = if target {
            source = None;
            if self.visited_target {
                return Err(invalid());
            }
            self.visited_target = true;
            self.graph.active = active;
            self.replacement
        } else {
            if self.graph.peers.contains_key(path) {
                return Err(invalid());
            }
            source = self.graph.read_peer(path)?;
            source
                .as_ref()
                .map(|file| std::str::from_utf8(&file.data).map_err(|_| invalid()))
                .transpose()?
        };
        if let Some(text) = text {
            self.remaining = self.remaining.checked_sub(text.len()).ok_or_else(invalid)?;
            let doc = includes::parse(text)?;
            // Reserve the slot before walking children to reject cycles.
            if !target {
                self.graph.peers.insert(path.to_owned(), None);
            }
            for node in doc.nodes() {
                self.graph.effects.record(path, node, text, active)?;
                if node.name().value() == "include" {
                    let (child, optional) = includes::reference(path, node)?;
                    self.visit(&child, optional, depth + 1, active)?;
                }
            }
        } else if !(optional || target && self.repair) {
            return Err(invalid());
        }
        if !target {
            self.graph.peers.insert(path.to_owned(), source);
        }
        Ok(())
    }
}
