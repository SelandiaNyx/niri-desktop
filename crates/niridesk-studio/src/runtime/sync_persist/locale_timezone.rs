//! Checked language/clock writes and explicit host timezone changes.
//! Only publish verified changes to the shell. A disconnected or older
//! daemon does not invalidate a successful local save and is never asked
//! to persist a second copy. No file I/O or service calls on GTK.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION, UiLocale};
use niridesk_sys::{LanguageDocument, SystemTimezone, TimezoneError};

use crate::runtime::StudioRuntime;

pub(crate) enum LanguageEdit {
    Locale {
        expected: UiLocale,
        target: UiLocale,
    },
    Clock {
        source: Box<LanguageDocument>,
        target: Option<String>,
    },
    Undo(Box<LanguageDocument>),
}

impl LanguageEdit {
    fn save(self, root: &Path) -> io::Result<LanguageDocument> {
        match self {
            Self::Locale { expected, target } => {
                LanguageDocument::open_in(root)?.set_locale(expected, target)
            }
            Self::Clock { source, target } => {
                let expected = source.values().effective_clock_timezone();
                source.set_clock(expected, target.as_deref())
            }
            Self::Undo(source) => source.undo(),
        }
    }
}

pub(crate) fn preview_message(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "预览模式不会更改语言或时区。",
        "Preview mode leaves language and time zones unchanged.",
    )
}

pub(crate) fn language_error(loc: UiLocale, kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::AlreadyExists => tr(
            loc,
            "设置已在其他位置更改。请刷新后重试。",
            "Settings changed elsewhere. Refresh and try again.",
        ),
        ErrorKind::InvalidInput => tr(
            loc,
            "此时区不可用。请重新选择。",
            "This time zone is unavailable. Choose another.",
        ),
        ErrorKind::InvalidData | ErrorKind::FileTooLarge => tr(
            loc,
            "无法核实语言与时钟设置。请刷新并检查配置。",
            "Could not verify language and clock settings. Refresh and check the configuration.",
        ),
        _ => tr(
            loc,
            "无法保存语言与时钟设置。请检查权限和可用空间。",
            "Could not save language and clock settings. Check permissions and free space.",
        ),
    }
}

/// Keep protocol-1 framing and all old Bincode tags. A peer with a different
/// version receives no extension. An earlier protocol-1 daemon may close the
/// connection on this optional request. Never fall back to SetLocale or
/// SetClockTimezone, which would create a competing write.
async fn notify_shell(socket: &Path) -> bool {
    tokio::time::timeout(Duration::from_millis(1200), async {
        let Ok(mut client) = IpcClient::connect(socket).await else {
            return false;
        };
        if !matches!(
            client.call(DaemonRequest::Ping).await,
            Ok(DaemonResponse::Pong {
                protocol_version: PROTOCOL_VERSION,
                ..
            })
        ) {
            return false;
        }
        matches!(
            client.call(DaemonRequest::ReloadLanguage).await,
            Ok(DaemonResponse::Ack { .. })
        )
    })
    .await
    .unwrap_or(false)
}

async fn publish_language(
    op: LanguageEdit,
    root: PathBuf,
    socket: PathBuf,
) -> Result<(LanguageDocument, bool), ErrorKind> {
    let document = tokio::task::spawn_blocking(move || op.save(&root))
        .await
        .map_err(|_| ErrorKind::Other)?
        .map_err(|error| error.kind())?;
    Ok((document, notify_shell(&socket).await))
}

impl StudioRuntime {
    pub(crate) fn edit_language(
        &self,
        op: LanguageEdit,
        done: impl FnOnce(Result<(LanguageDocument, bool), ErrorKind>) + 'static,
    ) {
        if self.read_only_mode {
            done(Err(ErrorKind::PermissionDenied));
            return;
        }
        let socket = self.socket_path.clone();
        let lock = self.theme_write_lock.clone();
        self.spawn_on_main(
            async move {
                let _guard = lock.lock().await;
                let root = tokio::task::spawn_blocking(niridesk_sys::state_root_dir)
                    .await
                    .map_err(|_| ErrorKind::Other)?;
                publish_language(op, root, socket).await
            },
            done,
        );
    }

    pub(crate) fn change_system_timezone(
        &self,
        current: SystemTimezone,
        target: String,
        undo: bool,
        done: impl FnOnce(Result<(SystemTimezone, bool), TimezoneError>) + 'static,
    ) {
        if self.read_only_mode {
            done(Err(TimezoneError::Protected));
            return;
        }
        // A card can be rebuilt while a system authentication prompt is
        // still open. Prevent a new instance from starting a second prompt.
        if self.timezone_changing.replace(true) {
            done(Err(TimezoneError::Busy));
            return;
        }
        let changing = self.timezone_changing.clone();
        let socket = self.socket_path.clone();
        let old = current.name().map(str::to_owned);
        let receipt = self.timezone_undo.clone();
        self.spawn_on_main(
            async move {
                let applied = current.change(&target).await?;
                Ok((applied, notify_shell(&socket).await))
            },
            move |result| {
                changing.set(false);
                if let Ok((applied, _)) = &result {
                    *receipt.borrow_mut() =
                        old.filter(|_| !undo).map(|name| (applied.clone(), name));
                }
                done(result);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_ipc::{RpcRequestEnvelope, RpcResponseEnvelope, read_frame, write_frame};
    use std::fs;
    use tokio::net::UnixListener;

    use niridesk_sys::fs_safe::sockets::SocketWorkspace;

    #[tokio::test]
    async fn negotiate_then_send_only_the_read_only_extension() {
        let dir = SocketWorkspace::new().unwrap();
        for (idx, version, accept) in [
            (0, PROTOCOL_VERSION, true),
            (1, PROTOCOL_VERSION, false),
            (2, 255, false),
        ] {
            let socket = dir.path().join(idx.to_string());
            let listener = UnixListener::bind(&socket).unwrap();
            let server = async {
                let (mut peer, _) = listener.accept().await.unwrap();
                let (ping, codec): (RpcRequestEnvelope, _) =
                    read_frame(&mut peer).await.unwrap().unwrap();
                assert_eq!(ping.request, DaemonRequest::Ping);
                write_frame(
                    &mut peer,
                    codec,
                    &RpcResponseEnvelope {
                        request_id: ping.request_id,
                        response: DaemonResponse::Pong {
                            pid: 1,
                            protocol_version: version,
                            timestamp_ns: 0,
                        },
                    },
                )
                .await
                .unwrap();
                let next = read_frame::<_, RpcRequestEnvelope>(&mut peer)
                    .await
                    .unwrap();
                if version != PROTOCOL_VERSION {
                    assert!(next.is_none());
                    return;
                }
                let (reload, _) = next.unwrap();
                assert_eq!(reload.request, DaemonRequest::ReloadLanguage);
                if accept {
                    write_frame(
                        &mut peer,
                        codec,
                        &RpcResponseEnvelope {
                            request_id: reload.request_id,
                            response: DaemonResponse::Ack {
                                message: "ok".into(),
                            },
                        },
                    )
                    .await
                    .unwrap();
                }
            };
            let (published, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(notify_shell(&socket), server)
            })
            .await
            .unwrap();
            assert_eq!(published, accept);
        }
    }

    #[tokio::test]
    async fn save_failures_never_notify_and_offline_undo_still_works() {
        let dir = SocketWorkspace::new().unwrap();
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        let path = dir.path().join("language.json");
        fs::write(&path, "malformed").unwrap();
        let edit = || LanguageEdit::Locale {
            expected: UiLocale::ZhCn,
            target: UiLocale::EnUs,
        };
        assert!(
            publish_language(edit(), dir.path().to_owned(), socket.clone())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(25), listener.accept())
                .await
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "malformed");
        drop(listener);
        fs::remove_file(&path).unwrap();
        let (document, online) = publish_language(edit(), dir.path().to_owned(), socket.clone())
            .await
            .unwrap();
        assert!(!online);
        let (restored, online) = publish_language(
            LanguageEdit::Undo(Box::new(document)),
            dir.path().to_owned(),
            socket,
        )
        .await
        .unwrap();
        assert!(!online);
        assert!(!path.exists());
        assert_eq!(restored.values().ui_language, "zh_CN");
    }
}
