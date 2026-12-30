//! File-specific preflight against a reviewed baseline. Niri validates a
//! disposable copy including the root configuration. Script validators are
//! syntax-only, with no startup files, interactive shell or user-provided argv.
//! System files use the same policy again inside the authenticated helper.

use super::{
    ConfigDocument, ConfigFilesManager, ConfigSyntaxKind, MAX_CONFIG_FILE_BYTES, SystemOpsError,
    path_guard::denied,
    validators::{validate_jsonc_text, validate_spa_json_text, validate_toml_or_ini},
};
use crate::system_ops::create_unique_stage_dir;
use std::io;
use std::time::Duration;
use tokio::process::Command;

impl ConfigFilesManager {
    pub(super) async fn validate(
        &self,
        doc: &ConfigDocument,
        content: Option<&str>,
        undo: bool,
    ) -> Result<(), SystemOpsError> {
        let entry = doc.entry();
        if entry.read_only {
            return Err(denied());
        }
        let text = content.unwrap_or_default();
        if text.len() > MAX_CONFIG_FILE_BYTES || text.contains('\0') {
            return Err(SystemOpsError::Validation(
                "invalid configuration size or encoding".into(),
            ));
        }
        if let Some(env) = &doc.0.environment {
            return env.validate_proposed(content);
        }
        if let Some(ctx) = &doc.0.regional {
            if doc.content() == content {
                return Ok(());
            }
            use niridesk_config::proof::Operation;
            let op = if undo {
                Operation::Undo
            } else {
                Operation::Save
            };
            return ctx
                .check(doc.content(), content, op)
                .map(|_| ())
                .map_err(|e| SystemOpsError::Validation(e.to_string()));
        }
        if let Some(target) = doc.0.location.target {
            return target.validate(doc.content(), content).map_err(|err| {
                if target == niridesk_config::SystemTarget::Blacklist {
                    SystemOpsError::PermissionDenied(err)
                } else {
                    SystemOpsError::Validation(err)
                }
            });
        }
        if entry.requires_polkit {
            return Err(denied());
        }
        if matches!(entry.syntax, ConfigSyntaxKind::Kdl) {
            if let Some(plan) = &doc.1 {
                return plan.validate(content).await;
            }
            if let Some((tree, leaf)) = doc.niri_leaf() {
                crate::niri::raw_editor::guard_leaf(doc.text(), content)?;
                return tree
                    .validate_slot(leaf, content.map(str::to_owned))
                    .await
                    .map_err(|_| SystemOpsError::Validation("Niri validation failed".into()));
            }
            return crate::niri::raw_editor::Plan::capture(self, doc, content)?
                .validate(content)
                .await;
        }
        let Some(text) = content else { return Ok(()) };
        match entry.id.as_str() {
            "app.zed" => return validate_jsonc_text(text),
            "app.pipewire_echo_cancel"
            | "app.wireplumber_usb_guard"
            | "app.pipewire_pulse_wine_guard" => {
                validate_spa_json_text(text)?;
                if !crate::audio_guard::allowed_audio_content(&entry.id, Some(text)) {
                    return Err(SystemOpsError::Validation("unrecognized audio rule".into()));
                }
                return Ok(());
            }
            "app.fish" => return script("fish", &["--no-config", "--no-execute"], text).await,
            "app.bashrc" => return script("bash", &["--noprofile", "--norc", "-n"], text).await,
            "app.nvim" => return script("luac", &["-p"], text).await,
            _ => {}
        }
        match entry.syntax {
            ConfigSyntaxKind::Json => {
                serde_json::from_str::<serde_json::Value>(text)?;
            }
            ConfigSyntaxKind::IniOrConf => validate_toml_or_ini(text, false)?,
            ConfigSyntaxKind::Toml => {
                // Delimiter balancing alone misses duplicate keys, invalid
                // table redefinitions and unquoted strings.
                toml::from_str::<toml::Table>(text).map_err(|err| {
                    let line = err.span().map_or(1, |span| {
                        text.as_bytes()[..span.start.min(text.len())]
                            .iter()
                            .filter(|&&v| v == b'\n')
                            .count()
                            + 1
                    });
                    SystemOpsError::Validation(format!("invalid TOML on line {line}"))
                })?;
            }
            ConfigSyntaxKind::PlainText | ConfigSyntaxKind::Kdl => {}
        }
        Ok(())
    }
}

async fn script(tool: &str, args: &[&str], text: &str) -> Result<(), SystemOpsError> {
    let program = crate::cmd_env::resolve_polkit_target(tool)
        .ok_or_else(|| SystemOpsError::Validation("syntax validator unavailable".into()))?;
    // Use a private path for parse-only tools. User text is not a shell
    // command argument. Even history, config and cache files stay private.
    let mut scratch = create_unique_stage_dir("niridesk-parse")?;
    scratch.create_input(std::path::Path::new("source"), text.as_bytes())?;
    scratch.seal()?;
    let mut cmd = Command::new(program);
    let root = scratch.bind(cmd.as_std_mut())?;
    cmd.env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_DATA_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .args(args)
        .arg(root.join("source"));
    let output = crate::polkit::run_command_output_bounded_async(
        cmd,
        Duration::from_secs(4),
        8192,
        "validate script",
    )
    .await
    .map_err(|err| match err {
        crate::polkit::PkexecError::TimedOut { .. } => {
            SystemOpsError::Io(io::ErrorKind::TimedOut.into())
        }
        _ => SystemOpsError::Validation("syntax validator unavailable".into()),
    })?;
    scratch.verify()?;
    if !output.status.success() {
        // Some validators quote full lines or secrets. Do not log stderr.
        return Err(SystemOpsError::Validation("invalid script syntax".into()));
    }
    Ok(())
}
