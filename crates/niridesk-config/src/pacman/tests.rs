//! Offline parser and protocol fixtures, including adversarial raw submissions.
//! The policy must hold even without any help from the structured editor.
use super::*;

const A: &str = "Server = https://one.example/Arch/$repo/os/$arch";
const B: &str = "Server = https://two.example/arch/$repo/os/$arch/";
const H: &str = "Server = http://old.example/arch/$repo/os/$arch";
const OPTIONS: &str = "[options]\nArchitecture = auto\nSigLevel = Required DatabaseOptional\n";
const INCLUDE: &str = "Include = /etc/pacman.d/mirrorlist";

#[test]
fn direct_consumer_order_and_independent_repositories() {
    let text = format!(
        "{OPTIONS}[custom]\nSigLevel = Never\nServer = file:///srv/pkg\n[extra]\n{INCLUDE}\n[core]\nUsage = All\n{INCLUDE}\n"
    );
    assert_eq!(repositories(&text).unwrap(), ["extra", "core"]);
    let defaults = format!(
        "{}HoldPkg = pacman glibc\nLocalFileSigLevel = Optional\nCheckSpace\nColor\nParallelDownloads = 5\nDownloadUser = alpm\n[core]\n{INCLUDE}",
        OPTIONS
    );
    assert_eq!(repositories(&defaults).unwrap(), ["core"]);
    assert_eq!(
        repositories(&text.replace("auto", "x86_64")).unwrap(),
        ["extra", "core"]
    );
    assert_eq!(
        repositories(&format!("{OPTIONS}[core]\n#{INCLUDE}")),
        Err(MirrorIssue::NotIncluded)
    );
}

#[test]
fn never_infer_or_follow_ambiguous_includes() {
    for unknown in [
        format!("[core]\n{INCLUDE}"),
        format!("{OPTIONS}{INCLUDE}"),
        format!("{OPTIONS}Architecture = auto\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}XferCommand = x\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}RootDir = /alt\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}otherOption = true\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}ParallelDownloads = 0\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}Color = true\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}SigLevel = PackageOptional\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE}\nSigLevel = TrustAll"),
        format!("{OPTIONS}[core]\nSigLevel = Never\nUsage = All\n{INCLUDE}"),
        format!("{OPTIONS}[core]\nUsage = Search\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE}\nUsage = Search"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n{A}"),
        format!("{OPTIONS}[core]\n{A}\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n[core]\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE} # note"),
        format!("{OPTIONS}[../x]\n{INCLUDE}"),
        format!("{OPTIONS}[core]\n{INCLUDE}*"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n[custom]\nInclude = ../etc/x"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n[custom]\nInclude = /etc/pacman.d/*.conf"),
        format!("{OPTIONS}[core]\n{INCLUDE}\n#\u{202e}"),
    ] {
        assert!(repositories(&unknown).is_err(), "{unknown}");
    }
}

#[test]
fn moves_only_within_runs_and_preserves_every_byte() {
    let before = format!("# header\r\n{A}\r\n# {B}\t\n{H}\n\n{B}");
    let layout = Layout::parse(&before);
    assert_eq!(layout.servers().len(), 4);
    let after = layout
        .render(&[(1, true), (0, false), (2, true), (3, true)])
        .unwrap();
    assert_eq!(after, format!("# header\r\n {B}\t\r\n#{A}\n{H}\n\n{B}"));
    for (a, b) in [(&before, &after), (&after, &before)] {
        validate_change(Some(a), Some(b)).unwrap();
    }
    for bad in [
        &[(0, true), (0, false), (2, true), (3, true)][..],
        &[(0, true), (1, false), (2, false), (3, true)],
        &[(0, true), (3, false), (2, true), (1, true)],
        &[(0, true), (4, false), (2, true), (3, true)],
        &[(0, true), (1, false)],
    ] {
        assert!(layout.render(bad).is_err());
    }
    assert_eq!(
        layout.render(&[(0, false), (1, false), (2, true), (3, false)]),
        Err(MirrorIssue::NoActiveHttps)
    );
}

#[test]
fn raw_changes_cannot_invent_urls_or_cross_headers() {
    let before = format!("{A}\n#{B}\n{A}\n{H}\n# region\n{B}\n");
    for bad in [
        before.replace("Arch", "arch"),
        before.replace(A, B),
        before.replace(B, A),
        before.replace(H, &format!("#{H}")),
        before.replace(H, A),
        before.replace("region", "custom"),
        before.replace('\n', "\r\n"),
        before.replace("# ", ""),
        before.replace(" = ", "="),
        format!("{before}{B}"),
        format!("{B}\n#{B}\n{A}\n{H}\n# region\n{A}\n"),
        format!("{A}\n#{B}\n{A}\n{H}\nSigLevel = Never\n{B}\n"),
        format!("{A}\n#{B}\n{A}\n{H}\n{INCLUDE}\n{B}\n"),
        format!("#{A}\n#{B}\n#{A}\n{H}\n# region\n#{B}\n"),
    ] {
        assert!(validate_change(Some(&before), Some(&bad)).is_err(), "{bad}");
        assert!(validate_change(Some(&bad), Some(&before)).is_err());
    }
    assert!(validate_change(None, Some(A)).is_err());
    assert!(validate_change(Some(A), None).is_err());
}

#[test]
fn no_unfreeze_of_http_or_unrecognized_urls() {
    let before = format!("{H}\n#{A}\n##{B}");
    let layout = Layout::parse(&before);
    assert_eq!(layout.issue(), Some(MirrorIssue::NoActiveHttps));
    assert_eq!(layout.servers().len(), 2);
    assert!(layout.render(&[(0, true), (1, true)]).is_err());
    for url in [
        "http://localhost/$repo/$arch",
        "https://127.0.0.1/$repo/$arch",
        "https://mirror.lan/$repo/$arch",
        "https://mirror.example/$repo",
        "https://a:b@host.example/$repo/$arch",
        "https://x.example:8443/$repo/$arch",
        "https://host.example/$repo/../$arch",
        "https://host.example/$repo/$repo/$arch",
        "https://host.example/$repo/$arch?token=secret",
        "https://h.example/$repo/%2e/$arch",
        "https://x.example/$repo/$arch #inline",
        "file:///tmp/$repo/$arch",
    ] {
        let parsed = Layout::parse(&format!("Server = {url}\n{A}"));
        assert_eq!(parsed.issue(), Some(MirrorIssue::UnsupportedList), "{url}");
        assert_eq!(parsed.servers().len(), 1);
    }
}
