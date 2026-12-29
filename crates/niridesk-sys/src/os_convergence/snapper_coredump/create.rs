//! One confirmed Snapper creation. Check config and subvolume before and
//! after Polkit. The number alone is ambiguous; require an exact description,
//! fresh number and per-operation metadata from the selected config. An
//! uncertain result never authorizes deletion or automatic replay.

use std::time::Duration;

use crate::cmd_env::resolve_polkit_target;
use crate::deep_kernel::build_snapper_create_polkit_args;
use crate::polkit::{PkexecError, run_pkexec_strict_async, trusted_executable};
use niridesk_config::proof;

use super::{SnapperConfig, SnapperInventory, SnapshotIssue, probe_snapper_inventory};
use SnapshotIssue::*;

fn arguments(
    config: &SnapperConfig,
    description: &str,
    marker: &str,
) -> Result<Vec<String>, SnapshotIssue> {
    if !config.accepts_description(description) || !proof::is_token(marker) {
        return Err(InvalidDescription);
    }
    let mut args = build_snapper_create_polkit_args(&config.name, description)
        .map_err(|_| InvalidDescription)?;
    args.extend(["--userdata".to_owned(), format!("nirideskid={marker}")]);
    Ok(args)
}

fn number(stdout: &[u8]) -> Option<u32> {
    let value = std::str::from_utf8(stdout).ok()?.strip_suffix('\n')?;
    let id = value.parse::<u32>().ok()?;
    (id != 0 && id.to_string() == value).then_some(id)
}

fn verify(
    before: &SnapperInventory,
    after: &SnapperInventory,
    config: &SnapperConfig,
    description: &str,
    marker: &str,
    id: u32,
) -> Result<(), SnapshotIssue> {
    let wrong_config = |inv: &SnapperInventory| {
        inv.issue.is_some()
            || inv.selected.as_ref() != Some(config)
            || !inv.configs.contains(config)
    };
    if wrong_config(before)
        || wrong_config(after)
        || before
            .snapshots
            .iter()
            .any(|r| r.id == id || r.request.as_deref() == Some(marker))
    {
        return Err(CreateUnconfirmed);
    }
    let mut matching = after
        .snapshots
        .iter()
        .filter(|r| r.request.as_deref() == Some(marker));
    let Some(row) = matching.next() else {
        return Err(CreateUnconfirmed);
    };
    if matching.next().is_some()
        || row.id != id
        || &row.config != config
        || row.kind != "single"
        || row.writable
        || row.description_key != proof::content("snapper-description", Some(description))
    {
        return Err(CreateUnconfirmed);
    }
    Ok(())
}

pub async fn create_snapper_snapshot_via_polkit(
    config: &SnapperConfig,
    description: &str,
) -> Result<(u32, SnapperInventory), SnapshotIssue> {
    let marker = proof::new_nonce().map_err(|_| Unavailable)?;
    create(
        config,
        description,
        &marker,
        || probe_snapper_inventory(Some(config)),
        submit,
    )
    .await
}

/// A protected upgrade can only use the reviewed unique root. A missing
/// receipt or a failed post-authorization inspection blocks the second
/// authorization exactly as it blocks confirmation on the snapshot card.
pub(crate) async fn create_upgrade_snapshot(config: SnapperConfig) -> Result<u32, SnapshotIssue> {
    let marker = proof::new_nonce().map_err(|_| Unavailable)?;
    let (id, _) = create(
        &config,
        "NiriDesk Studio Pre-Upgrade",
        &marker,
        || super::probe::upgrade_inventory(&config),
        submit,
    )
    .await?;
    Ok(id)
}

async fn submit(mut args: Vec<String>) -> Result<Vec<u8>, SnapshotIssue> {
    let executable = resolve_polkit_target("snapper")
        .filter(|p| trusted_executable(p))
        .ok_or(Missing)?;
    args[0] = executable.to_str().ok_or(Missing)?.to_owned();
    args.insert(0, "--disable-internal-agent".into());
    match run_pkexec_strict_async(&args, Duration::from_secs(90), "create snapshot").await {
        Ok(output) => Ok(output.stdout),
        Err(PkexecError::Dismissed) => Err(Cancelled),
        Err(PkexecError::NotFound | PkexecError::AuthOrExecFailed(_)) => Err(AuthFailed),
        Err(_) => Err(CreateUnconfirmed),
    }
}

async fn create<R, W>(
    config: &SnapperConfig,
    description: &str,
    marker: &str,
    mut inventory: impl FnMut() -> R,
    submit: impl FnOnce(Vec<String>) -> W,
) -> Result<(u32, SnapperInventory), SnapshotIssue>
where
    R: Future<Output = Result<SnapperInventory, SnapshotIssue>>,
    W: Future<Output = Result<Vec<u8>, SnapshotIssue>>,
{
    let args = arguments(config, description, marker)?;
    let before = inventory().await?;
    if let Some(error) = before.issue {
        return Err(error);
    }
    if before.selected.as_ref() != Some(config)
        || !before.configs.contains(config)
        || before
            .snapshots
            .iter()
            .any(|r| r.request.as_deref() == Some(marker))
    {
        return Err(Changed);
    }
    // The CLI does not lock a config across Polkit authentication. Refuse
    // to report success after a reconfiguration, timeout or missed receipt.
    // Even failed commands may have created a snapshot before returning.
    let output = match submit(args).await {
        Err(error @ (Cancelled | AuthFailed | Missing)) => return Err(error),
        other => other,
    };
    let after = inventory().await.map_err(|_| CreateUnconfirmed)?;
    let id = output
        .ok()
        .and_then(|bytes| number(&bytes))
        .ok_or(CreateUnconfirmed)?;
    verify(&before, &after, config, description, marker, id)?;
    Ok((id, after))
}

#[cfg(test)]
mod tests {
    use super::super::probe;
    use super::*;
    use serde_json::json;
    fn report(volume: &str, id: u32, request: &str, description: &str) -> SnapperInventory {
        let config = SnapperConfig {
            name: "data".into(),
            subvolume: volume.to_owned(),
        };
        let rows = json!({"data":[
            {"number":8,"subvolume":volume,"date":"2026-09-01","type":"single","description":"same"},
            {"number":id,"subvolume":volume,"date":"2026-09-01","type":"single","description":description,"userdata":{"nirideskid":request}}
        ]});
        SnapperInventory {
            configs: vec![config.clone()],
            selected: Some(config.clone()),
            snapshots: probe::snapshots(&rows.to_string(), &config).unwrap(),
            issue: None,
        }
    }
    #[test]
    fn number_output_is_not_a_receipt_and_description_is_never_a_command() {
        for bad in [
            "42",
            "0\n",
            "+1\n",
            "-2\n",
            "1\0\n",
            "1\r\n",
            "snap 42\n",
            "\n",
            "042\n",
            "42\n43\n",
            "42..\n",
            "1 \n",
            "4294967296\n",
        ] {
            assert!(number(bad.as_bytes()).is_none());
        }
        assert_eq!(number(b"42\n"), Some(42));
        let cfg = SnapperConfig {
            name: "data".into(),
            subvolume: "/home".into(),
        };
        let marker = "a".repeat(64);
        let args = arguments(&cfg, "report $(name) --command", &marker).unwrap();
        assert_eq!(args[6], "report $(name) --command");
        assert_eq!(args[8], format!("nirideskid={marker}"));
        for value in ["", " name", "name\n", "secret=hidden", "same\u{202e}"] {
            assert!(arguments(&cfg, value, &marker).is_err());
        }
    }

    #[test]
    fn deny_volume_drift_reused_number_duplicate_descriptions_and_stale_readback() {
        let marker = "a".repeat(64);
        let other = "b".repeat(64);
        let before = report("/data", 9, &other, "same");
        let selected = before.selected.as_ref().unwrap();
        let confirm =
            |after: &SnapperInventory, id| verify(&before, after, selected, "same", &marker, id);
        assert!(confirm(&report("/data", 10, &marker, "same"), 10).is_ok());
        assert!(confirm(&report("/data", 10, &marker, "same"), 8).is_err());
        assert!(confirm(&report("/other", 10, &marker, "same"), 10).is_err());
        assert!(confirm(&report("/data", 9, &marker, "same"), 9).is_err());
        assert!(confirm(&report("/data", 10, &other, "same"), 10).is_err());
        assert!(confirm(&report("/data", 10, &marker, "same "), 10).is_err());
        let mut after = report("/data", 10, &marker, "same");
        after.snapshots[0].writable = true;
        assert!(confirm(&after, 10).is_err());
        after.snapshots[0].writable = false;
        after.snapshots[1].request = Some(marker.clone());
        assert!(confirm(&after, 10).is_err());
        after.issue = Some(Unavailable);
        assert!(confirm(&after, 10).is_err());
    }

    #[tokio::test]
    async fn unique_root_is_required_before_dispatch_and_after_authorization() {
        use std::cell::Cell;
        use std::future::ready;
        let valid = r#"{"configs":[{"config":"data","subvolume":"/"}]}"#;
        let (config, _) = probe::upgrade_configs(valid, None).unwrap();
        let marker = "c".repeat(64);
        for invalid in [
            r#"{"configs":[{"config":"data","subvolume":"/home"},{"config":"other","subvolume":"/"}]}"#,
            r#"{"configs":[{"config":"data","subvolume":"/"},{"config":"other","subvolume":"/"}]}"#,
            r#"{"configs":[{"config":"data","subvolume":"/home"}]}"#,
        ] {
            for invalid_before in [true, false] {
                let dispatched = Cell::new(false);
                let result = create(
                    &config,
                    "same",
                    &marker,
                    || {
                        let before = !dispatched.get();
                        let input = if invalid_before == before {
                            invalid
                        } else {
                            valid
                        };
                        ready(probe::upgrade_configs(input, Some(&config)).map(|_| {
                            if before {
                                report("/", 9, &"d".repeat(64), "same")
                            } else {
                                report("/", 10, &marker, "same")
                            }
                        }))
                    },
                    |_| {
                        dispatched.set(true);
                        ready(Ok(b"10\n".to_vec()))
                    },
                )
                .await;
                assert_eq!(dispatched.get(), !invalid_before);
                if invalid_before {
                    assert!(matches!(result, Err(Changed | Unavailable)));
                } else {
                    assert!(matches!(result, Err(CreateUnconfirmed)));
                }
            }
        }
    }

    #[tokio::test]
    async fn scripted_authorization_and_readback_do_not_retry_or_mistake_failure_for_success() {
        use std::cell::Cell;
        use std::future::ready;
        let config = SnapperConfig {
            name: "data".to_string(),
            subvolume: "/data".to_string(),
        };
        let marker = "f".repeat(64);
        for (case, reads, writes) in [
            ("cancelled", 1, 1),
            ("denied", 1, 1),
            ("drift-before", 1, 0),
            ("drift-after", 2, 1),
            ("timeout", 2, 1),
            ("missing-reply", 2, 1),
            ("confirmed", 2, 1),
        ] {
            let read = Cell::new(0usize);
            let sent = Cell::new(0usize);
            let run = create(
                &config,
                "same",
                &marker,
                || {
                    let first = read.get() == 0;
                    read.set(read.get() + 1);
                    let volume = if matches!(
                        (first, case),
                        (true, "drift-before") | (false, "drift-after")
                    ) {
                        "/other"
                    } else {
                        "/data"
                    };
                    ready(if first {
                        Ok(report(volume, 9, &"e".repeat(64), "same"))
                    } else {
                        Ok(report(volume, 10, &marker, "same"))
                    })
                },
                |args| {
                    sent.set(sent.get() + 1);
                    assert_eq!(args[2], "data");
                    assert!(args[8].ends_with(&marker));
                    ready(match case {
                        "cancelled" => Err(Cancelled),
                        "denied" => Err(AuthFailed),
                        "missing-reply" => Ok(Vec::new()),
                        "timeout" => Err(CreateUnconfirmed),
                        _ => Ok(b"10\n".to_vec()),
                    })
                },
            )
            .await;
            assert_eq!((read.get(), sent.get()), (reads, writes), "{case}");
            match case {
                "confirmed" => assert_eq!(run.unwrap().0, 10),
                "cancelled" => assert!(matches!(run, Err(Cancelled))),
                "denied" => assert!(matches!(run, Err(AuthFailed))),
                "drift-before" => assert!(matches!(run, Err(Changed))),
                _ => assert!(matches!(run, Err(CreateUnconfirmed))),
            }
        }
    }
}
