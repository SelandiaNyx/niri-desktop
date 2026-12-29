//! Screen public configuration text before displaying a review or backup.
//! A positive match suppresses the entire preview. Never return redacted
//! bytes to a writer or log candidate values. Access checks run separately.

mod package;
pub use package::has_private_package_fields;

/// Additional guard for explicitly opened, otherwise public files. This
/// handles common inline assignments (including comments and JSON keys),
/// private key blocks and URL userinfo/query strings. No content is logged.
/// It cannot replace the path and permission checks made before each read.
pub fn has_private_fields(text: &str) -> bool {
    text.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") && lower.contains("private key-----") {
            return true;
        }
        if lower.split("://").skip(1).any(|part| {
            let address = part.split_whitespace().next().unwrap_or("");
            address.contains('?')
                || address
                    .split(['/', '#'])
                    .next()
                    .is_some_and(|host| host.contains('@'))
        }) {
            return true;
        }
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .any(|word| {
                let key = word.trim_matches(['-', '_']);
                matches!(
                    key,
                    "psk"
                        | "passwd"
                        | "pwd"
                        | "bearer"
                        | "authorization"
                        | "credentials"
                        | "auth"
                        | "passphrase"
                        | "cookie"
                        | "aws_access_key_id"
                ) || [
                    "password",
                    "secret",
                    "token",
                    "api_key",
                    "apikey",
                    "api-key",
                    "privatekey",
                    "private_key",
                    "private-key",
                    "accesskey",
                    "access_key",
                    "auth_key",
                    "authkey",
                    "sharedkey",
                    "shared_key",
                    "clientkey",
                ]
                .iter()
                .any(|s| key.ends_with(s))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::has_private_fields;

    #[test]
    fn public_templates_and_non_secret_url_paths_remain_visible() {
        for text in [
            "[core]\nInclude = /etc/pacman.d/mirrorlist\n",
            "Server = https://example.test/$repo/os/$arch",
            "Server = https://example.test/path/@bundle",
            "SigLevel = Required DatabaseOptional",
            "ParallelDownloads = 5",
            "127.0.0.1 localhost # local address",
        ] {
            assert!(!has_private_fields(text));
        }
    }

    #[test]
    fn suppress_comments_private_keys_url_secrets_and_common_inline_fields() {
        for text in [
            "# https://user@example.test",
            "Server = https://user:example@mirror.example.test/path",
            "server=http://mirror.example.test/list?key=example",
            "-----BEGIN RSA PRIVATE KEY-----",
            "ClientSecret=\"test\"",
            "X-Api-Key: test",
            "{\"credentials\":{\"a\":\"b\"}}",
            "  access_token : test",
            "Environment=\"API_PASSWORD=example\"",
        ] {
            assert!(has_private_fields(text));
        }
    }
}
