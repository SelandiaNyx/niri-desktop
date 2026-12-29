//! Small allowlists for NiriDesk's vm.* sysctl and THP tmpfiles fragments.
//! These files may affect boot. Arbitrary tmpfiles operations, shell syntax,
//! continuations, duplicate keys and path substitutions are rejected.

const SWAP: &str = "vm.swappiness";
const MAPS: &str = "vm.max_map_count";
const CACHE: &str = "vm.vfs_cache_pressure";
const ENABLED: &str = "/sys/kernel/mm/transparent_hugepage/enabled";
const DEFRAG: &str = "/sys/kernel/mm/transparent_hugepage/defrag";

fn lines(text: &str, mut validate: impl FnMut(&str) -> Result<(), String>) -> Result<(), String> {
    for raw in text.split_inclusive('\n') {
        let line = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if line.contains('\\') || line.chars().any(|c| c.is_control() && c != '\t') {
            return Err("invalid escape or control in memory policy".into());
        }
        let line = line.trim_matches([' ', '\t']);
        if !line.is_empty() && !line.starts_with('#') {
            if !line.is_ascii() {
                return Err("non-ASCII memory rule".into());
            }
            validate(line)?;
        }
    }
    Ok(())
}

pub fn validate_vm(text: &str) -> Result<(), String> {
    let mut seen = Vec::with_capacity(3);
    lines(text, |line| {
        let (key, value) = line.split_once('=').ok_or("expected a sysctl assignment")?;
        let key = key.trim();
        let value = value.trim();
        if seen.iter().any(|s| s == key)
            || !value.bytes().all(|v| v.is_ascii_digit())
            || (value.len() > 1 && value.starts_with('0'))
        {
            return Err("duplicate or invalid sysctl assignment".into());
        }
        let number = value.parse::<u64>().map_err(|_| "invalid numeric value")?;
        if !matches!(
            (key, number),
            (SWAP, 0..=200) | (MAPS, 65_530..=2_147_483_642) | (CACHE, 10..=200)
        ) {
            return Err("unsupported sysctl key or value".into());
        }
        seen.push(key.to_owned());
        Ok(())
    })
}

pub fn validate_thp(text: &str) -> Result<(), String> {
    let mut enabled = false;
    let mut defrag = false;
    lines(text, |line| {
        // Only write exact kernel nodes. No path specifiers, ownership,
        // permissions, globbing, or recursive filesystem operations.
        let mut tokens = line.split_ascii_whitespace();
        if tokens.next() != Some("w-") {
            return Err("invalid tmpfiles operation".into());
        }
        let path = tokens.next();
        if !(0..4).all(|_| tokens.next() == Some("-")) {
            return Err("unsupported tmpfiles attributes".into());
        }
        match (path, tokens.next(), tokens.next()) {
            (Some(ENABLED), Some("always" | "madvise" | "never"), None) if !enabled => {
                enabled = true
            }
            (
                Some(DEFRAG),
                Some("always" | "defer" | "defer+madvise" | "madvise" | "never"),
                None,
            ) if !defrag => defrag = true,
            _ => return Err("unsupported or duplicate THP rule".into()),
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_checked_assignments() {
        validate_vm(
            "# 中文\r\nvm.swappiness=0\r\nvm.max_map_count = 1048576\nvm.vfs_cache_pressure = 80",
        )
        .unwrap();
        for body in [
            "vm.swappiness=201",
            "vm.swappiness=09",
            "vm.max_map_count=10",
            "vm.vfs_cache_pressure=9",
            "kernel.core_pattern=|/bin/id",
            "vm.swappiness=3\nvm.swappiness=2",
            "vm.swappiness=2\\\n3",
            "vm.swappiness=2\rfoo",
            "vm.swappiness=1;",
            "-vm.swappiness=1",
        ] {
            assert!(validate_vm(body).is_err());
        }
    }
    #[test]
    fn writes_to_two_kernel_nodes_only() {
        let good = format!("w- {ENABLED} - - - - madvise\nw- {DEFRAG} - - - - defer+madvise\n");
        validate_thp(&good).unwrap();
        for text in [
            good.repeat(2),
            good.replace("w-", "w+"),
            good.replace(ENABLED, "/etc/shadow"),
            good.replace(DEFRAG, "/sys/*"),
            good.replace(" - ", " root "),
            good.replace("madvise", "bad"),
            format!("{good}R /var/cache\n"),
            good.replace("w-", "w-\u{200d}"),
        ] {
            assert!(validate_thp(&text).is_err());
        }
    }
}
