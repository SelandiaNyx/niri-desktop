//! Reject private package configuration before rendering it, including
//! commented examples and historical backups. Generic key, header and URL
//! checks are shared with the package-file inspector. Never echo a match.

/// Treat unknown encoded URL authorities, fragments and credential options
/// conservatively. A public mode alone does not make credentials safe for a
/// live preview, a diff, local snapshots or a privileged receipt.
pub fn has_private_package_fields(text: &str) -> bool {
    if crate::privacy::has_private_fields(text) {
        return true;
    }
    text.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        let data = lower.trim_start_matches([' ', '\t', '#', ';']);
        if lower.split("://").skip(1).any(|part| {
            let uri = part.split_whitespace().next().unwrap_or("");
            let authority = uri.split('/').next().unwrap_or("");
            uri.contains('#') || authority.contains(['%', '\\', '@'])
        }) {
            return true;
        }

        if let Some((key, value)) = data.split_once(['=', ':']) {
            let name = key.trim().replace(['-', '_', ' ', '\t'], "");
            // Also reject protocol-relative or malformed authorities. An
            // unrecognized scheme must never turn URL credentials visible.
            if matches!(name.as_str(), "server" | "cacheserver")
                && (value.contains(['@', '?', '#'])
                    || value.contains("%40")
                    || value.contains("%3f"))
            {
                return true;
            }
            if matches!(
                name.as_str(),
                "key"
                    | "userpwd"
                    | "userpass"
                    | "login"
                    | "credential"
                    | "privkey"
                    | "authheader"
                    | "accessid"
                    | "proxyuser"
                    | "proxyuserpwd"
                    | "httppassword"
                    | "httpuser"
                    | "proxylogin"
                    | "proxyauthorization"
                    | "privatekey"
                    | "apikey"
                    | "clientsecret"
                    | "accesskey"
                    | "authkey"
            ) || name.ends_with("signingkey")
                || name.ends_with("secretkey")
            {
                return true;
            }
        }
        if data.starts_with("xfercommand") {
            // XferCommand can embed bare positional credentials. Ignore only
            // common disabled examples that do not carry auth arguments.
            if !line.trim_start().starts_with('#') {
                return true;
            }
            if lower.split_ascii_whitespace().any(|word| {
                word.starts_with("-u")
                    || word.starts_with("--user")
                    || word.starts_with("--proxy-user")
                    || word.starts_with("--http-user")
                    || word.starts_with("--key")
                    || word.starts_with("--cert")
                    || word.starts_with("--netrc")
            }) {
                return true;
            }
        }
        lower.contains("authorization:") || lower.contains("-----begin openssh private key")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognize_account_and_secret_fields_before_any_rendering() {
        for private in [
            "Server = https://user:pass@one.example/repo",
            "Server = https://user%3Apass%40one.example/repo",
            "Server = https://one.example/repo?sig=secret",
            "# Server = https://one.example/repo#inline",
            "CacheServer = //name:credentials@host.example/repo",
            "Server = //name%3Avalue%40host.example/repo",
            "# api_key = example",
            "# KEY = example",
            "# client-secret : example",
            "Signing_Key = example",
            "Proxy-Authorization: Basic example",
            "#XferCommand = curl -u user:pass %u",
            "XferCommand = /usr/bin/custom --do-anything",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        ] {
            assert!(has_private_package_fields(private));
        }
        let sample = "[options]\nHoldPkg = pacman archlinux-keyring\n# GPGDir = /etc/pacman.d/gnupg/\n#XferCommand = /usr/bin/curl -L -C - -f -o %o %u\nArchitecture = auto\nSigLevel = Required DatabaseOptional\n[core]\nInclude = /etc/pacman.d/mirrorlist\n";
        assert!(!has_private_package_fields(sample));
    }
}
