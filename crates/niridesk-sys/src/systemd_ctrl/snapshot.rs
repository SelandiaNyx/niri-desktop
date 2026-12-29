//! Resolve the exact service selected for review. A list row, template or package
//! file name cannot authorize a mutation. Re-read manager identities, the effective
//! definition and (for app panels) package ownership before and after execution.
//! Never retain the unit contents: Environment= can contain credentials.

use super::{
    ServiceError,
    transport::{self, READ_LIMIT},
};
#[cfg(test)]
use niridesk_config::services::verify_source;
use niridesk_config::services::{
    PACMAN, SHOW, bind_definition, owner_matches, parse_show, prove_install, source_identity,
};
pub use niridesk_config::services::{ServiceStatus, Snapshot, Target};
use std::path::Path;

async fn verify_package(package: &str, fragment: &Path) -> Result<(), ServiceError> {
    crate::validate_arch_package_name(package).map_err(|_| ServiceError::Package)?;
    let mut cmd = transport::fixed(PACMAN).map_err(|_| ServiceError::Package)?;
    cmd.args(["-Qqo", "--"]).arg(fragment);
    let raw = transport::bounded_read(cmd, 4096, false)
        .await
        .map_err(|_| ServiceError::Package)?;
    if !owner_matches(package, &raw) {
        return Err(ServiceError::Package);
    }
    Ok(())
}

/// Service-domain callers can check both sides of an activation relation
/// without asking for unit contents or constructing a writable plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceRelations {
    pub snapshot: Snapshot,
    pub triggers: Vec<String>,
    pub triggered_by: Vec<String>,
    pub requires: Vec<String>,
}

pub(crate) async fn observe_package_service(
    unit: &str,
    package: &str,
    permanent: bool,
) -> Result<ServiceRelations, ServiceError> {
    super::check_service_action(unit, false, crate::system_ops::SystemdUnitAction::Start)?;
    crate::validate_arch_package_name(package).map_err(|_| ServiceError::Package)?;
    inspect(
        &Target {
            unit: unit.into(),
            user: false,
            package: Some(package.into()),
        },
        permanent,
    )
    .await
}

pub(super) async fn observe(target: &Target, permanent: bool) -> Result<Snapshot, ServiceError> {
    Ok(inspect(target, permanent).await?.snapshot)
}

fn relation(report: &str, key: &str) -> Vec<String> {
    let mut names: Vec<_> = report
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names
}

async fn inspect(target: &Target, permanent: bool) -> Result<ServiceRelations, ServiceError> {
    let unit = target.unit.as_str();
    let show = ["show", "--all", SHOW, "--", unit];
    let info = transport::read(target.user, &show, READ_LIMIT).await?;
    let mut view = parse_show(target, &info)?;
    // Pin the identities before reading the effective definition. A second
    // manager query rejects reloads or activation during the other reads.
    let identity = source_identity(target, &view)?;
    let text = transport::read(target.user, &["cat", "--", unit], READ_LIMIT).await?;
    if let Some(pkg) = &target.package {
        verify_package(pkg, &view.fragment).await?;
    }
    let report = if permanent {
        Some(transport::read(target.user, &["is-enabled", "--", unit], READ_LIMIT).await?)
    } else {
        None
    };
    let latest = transport::read(target.user, &show, READ_LIMIT).await?;
    if parse_show(target, &latest)? != view {
        return Err(ServiceError::Changed);
    }
    bind_definition(target, &mut view, &identity, &text)?;
    if let Some(output) = report {
        let dir = target
            .user
            .then(|| {
                crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
                    .map_err(|_| ServiceError::Identity)
            })
            .transpose()?;
        let proof = prove_install(
            unit,
            target.user,
            &view.fragment,
            &text,
            &output,
            dir.as_deref(),
        )?;
        view.status.enablement = if proof.enabled { "enabled" } else { "disabled" }.into();
        view.install = Some(proof);
    }
    Ok(ServiceRelations {
        snapshot: view,
        triggers: relation(&latest, "Triggers="),
        triggered_by: relation(&latest, "TriggeredBy="),
        requires: relation(&latest, "Requires="),
    })
}

#[cfg(test)]
#[path = "tests/snapshot.rs"]
mod tests;
