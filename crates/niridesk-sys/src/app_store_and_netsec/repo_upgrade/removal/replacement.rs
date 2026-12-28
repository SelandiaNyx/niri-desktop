//! Migration never couples installation to deletion. Review the old package
//! separately and require the exact replacement and version on both passes.
//! A completed terminal process is not evidence that the replacement was installed.

use super::{
    PackageError, RemovalPlan, RemovalScope, guarded_names, is_bidi_or_format_char,
    preview_package_removal, probe, validate_arch_package_name,
};

fn validate(old: &str, replacement: &str) -> Result<(), PackageError> {
    guarded_names(&[old.to_owned()])?;
    if old == replacement || validate_arch_package_name(replacement).is_err() {
        return Err(PackageError::Invalid);
    }
    Ok(())
}

fn installed_version<'a>(name: &str, response: &'a str) -> Result<&'a str, PackageError> {
    let Some((found, version)) = response.strip_suffix('\n').and_then(|s| s.split_once(' ')) else {
        return Err(PackageError::Changed);
    };
    if found != name
        || version.is_empty()
        || version.len() > 256
        || version
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
    {
        return Err(PackageError::Changed);
    }
    Ok(version)
}

impl RemovalPlan {
    pub(super) async fn require_installed(&mut self, name: &str) -> Result<(), PackageError> {
        let response = probe(&self.executable, &["-Q", "--"], &[name.to_owned()])
            .await
            .map_err(|e| {
                if e == PackageError::Blocked {
                    PackageError::Changed
                } else {
                    e
                }
            })?;
        let version = installed_version(name, &response)?;
        self.replacement = Some((name.to_owned(), version.to_owned()));
        Ok(())
    }

    pub fn replacement(&self) -> Option<(&str, &str)> {
        self.replacement
            .as_ref()
            .map(|(n, v)| (n.as_str(), v.as_str()))
    }
}

pub async fn preview_replacement_removal(
    old: &str,
    replacement: &str,
) -> Result<RemovalPlan, PackageError> {
    validate(old, replacement)?;
    let mut plan = preview_package_removal(&[old.to_owned()], RemovalScope::Selected).await?;
    plan.require_installed(replacement).await?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_must_be_between_distinct_real_packages() {
        assert_eq!(
            validate("systemd", "alternative"),
            Err(PackageError::Protected)
        );
        for (old, new) in [
            ("app", "app"),
            ("foo;id", "app"),
            ("foo", "--noconfirm"),
            ("old", "../new"),
        ] {
            assert_eq!(validate(old, new), Err(PackageError::Invalid));
        }
        assert_eq!(validate("old-bin", "old"), Ok(()));
        assert_eq!(installed_version("app", "app 1:2-1\n"), Ok("1:2-1"));
        for invalid in [
            "",
            "other 1-1\n",
            "app \n",
            "app 1\napp 2\n",
            "app 1\u{202e}\n",
            "app 1",
        ] {
            assert_eq!(
                installed_version("app", invalid),
                Err(PackageError::Changed)
            );
        }
    }

    #[test]
    fn removing_replacement_or_changing_version_revokes_the_old_package_plan() {
        let mut plan = super::super::parse_preview(
            &["old".into()],
            RemovalScope::Selected,
            "/usr/bin/pacman".into(),
            "old\t1-1\t200\n",
        )
        .unwrap();
        let original = plan.clone();
        plan.replacement = Some(("new".into(), "1-2".into()));
        assert_eq!(plan.confirmed_args(&original), Err(PackageError::Changed));
        let mut updated = plan.clone();
        updated.replacement = Some(("new".into(), "1-3".into()));
        assert_eq!(plan.confirmed_args(&updated), Err(PackageError::Changed));
        assert_eq!(
            plan.confirmed_args(&plan).unwrap(),
            ["/usr/bin/pacman", "-R", "--noconfirm", "--", "old"]
        );
    }
}
