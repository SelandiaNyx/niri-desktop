//! Passive inspection of five local PAM service files and two module
//! paths. Explicit local evidence only. Never follow an include or symlink,
//! return raw arguments, authenticate, activate a daemon, or modify policy.
//! A visible rule does not establish that a particular login will use it.

mod parser;
#[cfg(test)]
mod tests;

use niridesk_fs::transaction::Directory;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PamRuleState {
    #[default]
    Unknown,
    SourceRejected,
    Unsupported,
    Missing,
    Empty,
    NoDirectRule,
    Includes,
    Direct,
    Conditional,
    EarlySuccess,
    LegacyFingerprint,
}

#[derive(Clone, Copy)]
pub(crate) enum Service {
    Lock,
    Greetd,
    Greeter,
    Polkit,
    Passwd,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::Lock => "niridesk-lock",
            Self::Greetd => "greetd",
            Self::Greeter => "greetd-greeter",
            Self::Polkit => "polkit-1",
            Self::Passwd => "passwd",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    Fingerprint,
    LoginKeyring,
    SessionKeyring,
    PasswordKeyring,
}

impl Rule {
    fn phase(self) -> &'static str {
        match self {
            Self::Fingerprint | Self::LoginKeyring => "auth",
            Self::SessionKeyring => "session",
            Self::PasswordKeyring => "password",
        }
    }

    fn module(self) -> &'static str {
        match self {
            Self::Fingerprint => "pam_fprintd.so",
            _ => "pam_gnome_keyring.so",
        }
    }

    /// Only a regular module under the standard system directory can
    /// be reported present. Existence is not a load or an ABI check.
    pub(crate) fn module_present(self) -> bool {
        let path = Path::new("/usr/lib/security").join(self.module());
        path.ancestors().enumerate().all(|(index, p)| {
            std::fs::symlink_metadata(p).is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && (if index == 0 {
                        m.is_file() && m.len() != 0
                    } else {
                        m.is_dir()
                    })
            })
        })
    }
}

pub(crate) struct Policy(Option<Directory>);

pub(crate) struct LocalFile(Result<String, PamRuleState>);

impl Policy {
    /// Blocking. Called from workers. The path is fixed even when an
    /// untrusted environment or a custom service name is supplied elsewhere.
    pub(crate) fn system() -> Self {
        Self(Directory::open(Path::new("/etc/pam.d"), 0).ok())
    }

    pub(crate) fn read(&self, service: Service) -> LocalFile {
        let Some(ref root) = self.0 else {
            return LocalFile(Err(PamRuleState::SourceRejected));
        };
        LocalFile(match root.read(OsStr::new(service.name()), LIMIT) {
            Ok(Some(file)) => String::from_utf8(file.data).map_err(|_| PamRuleState::Unsupported),
            Ok(None) => Err(PamRuleState::Missing),
            Err(error) if error.kind() == std::io::ErrorKind::FileTooLarge => {
                Err(PamRuleState::Unsupported)
            }
            Err(_) => Err(PamRuleState::SourceRejected),
        })
    }
}

impl LocalFile {
    pub(crate) fn evidence(&self, rule: Rule) -> PamRuleState {
        match &self.0 {
            Ok(data) => parser::classify(data, rule),
            Err(state) => *state,
        }
    }
}
