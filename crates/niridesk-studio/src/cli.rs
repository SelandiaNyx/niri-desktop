//! Parse local and remote Studio invocations without echoing untrusted text.
//! Linux filenames are byte sequences. Only structured options require UTF-8.
//! This parser performs no I/O, authorization or directory creation.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use niridesk_design::{UiLocale, tr};
use niridesk_ipc::{StudioTab, is_valid_studio_card_id};

/// Parsed command-line invocation options for `niridesk-studio`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudioCliArgs {
    pub initial_tab: Option<StudioTab>,
    pub initial_card: Option<String>,
    pub open_welcome: bool,
    pub self_test: bool,
    pub render_screenshots: Option<PathBuf>,
    pub help: bool,
}

/// Compatibility entry point for code that already has Unicode arguments.
pub fn parse_studio_cli<I, S>(args: I) -> Result<StudioCliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    parse_studio_os_args(args.into_iter().map(|s| OsString::from(s.as_ref())))
}

fn text(raw: &OsStr) -> Result<&str, String> {
    raw.to_str().map(str::trim).ok_or_else(|| {
        tr(
            UiLocale::from_env(),
            "参数编码无效。",
            "Invalid argument encoding.",
        )
        .into()
    })
}

fn destination(out: &mut StudioCliArgs, raw: &OsStr) -> Result<(), String> {
    let bytes = raw.as_bytes();
    if out.render_screenshots.is_some()
        || bytes.is_empty()
        || bytes.starts_with(b"-")
        || bytes.contains(&0)
        || bytes.iter().all(u8::is_ascii_whitespace)
    {
        return Err(tr(
            UiLocale::from_env(),
            "请指定一个导出目录。",
            "Specify one export folder.",
        )
        .into());
    }
    out.render_screenshots = Some(PathBuf::from(raw));
    Ok(())
}

fn card_id(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if is_valid_studio_card_id(raw) {
        return Ok(raw.into());
    }
    Err(tr(UiLocale::from_env(), "卡片标识无效。", "Invalid card ID.").into())
}

pub fn parse_studio_os_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<StudioCliArgs, String> {
    let loc = UiLocale::from_env();
    let mut out = StudioCliArgs::default();
    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        if let Some(dir) = raw.as_bytes().strip_prefix(b"--render-screenshots=") {
            destination(&mut out, OsStr::from_bytes(dir))?;
            continue;
        }
        match text(&raw)? {
            "" => continue,
            "-h" | "--help" | "help" => out.help = true,
            "--self-test" => out.self_test = true,
            "--welcome" | "--oobe" => out.open_welcome = true,
            "--render-screenshots" => {
                let dir = iter
                    .next()
                    .ok_or_else(|| tr(loc, "缺少导出目录。", "Missing export folder."))?;
                destination(&mut out, &dir)?;
            }
            "--tab" | "-t" => {
                let slug = iter
                    .next()
                    .ok_or_else(|| tr(loc, "缺少页面名称。", "Missing page name."))?;
                out.initial_tab = Some(resolve_tab_slug(text(&slug)?)?);
            }
            "--card" | "-c" => {
                let id = iter
                    .next()
                    .ok_or_else(|| tr(loc, "缺少卡片标识。", "Missing card ID."))?;
                out.initial_card = Some(card_id(text(&id)?)?);
            }
            option if option.starts_with("--tab=") => {
                out.initial_tab = Some(resolve_tab_slug(&option["--tab=".len()..])?);
            }
            option if option.starts_with("--card=") => {
                out.initial_card = Some(card_id(&option["--card=".len()..])?);
            }
            option if option.starts_with('-') => {
                return Err(tr(loc, "无法识别该选项。", "Unknown option.").into());
            }
            page => out.initial_tab = Some(resolve_tab_slug(page)?),
        }
    }
    if out.render_screenshots.is_some() && (out.self_test || out.open_welcome) {
        return Err(tr(
            loc,
            "导出请与自检或欢迎向导分开运行。",
            "Run export separately from self-test or welcome.",
        )
        .into());
    }
    Ok(out)
}

pub fn resolve_tab_slug(slug: &str) -> Result<StudioTab, String> {
    if let Some(t) = StudioTab::from_slug(slug) {
        return Ok(t);
    }
    match slug.trim().to_ascii_lowercase().as_str() {
        "theme" | "themes" | "visual" => Ok(StudioTab::Appearance),
        "wallpaper" | "workshop" => Ok(StudioTab::Wallpapers),
        "displays" | "monitors" | "desktop" | "input" => Ok(StudioTab::DisplayInput),
        "sound" | "pipewire" | "mixer" | "capture" | "ocr" => Ok(StudioTab::AudioCapture),
        "wifi" | "bt" | "remote" | "ssh" => Ok(StudioTab::NetworkRemote),
        "gaming" | "monitor" | "xe" | "processes" => Ok(StudioTab::PerformanceGaming),
        "storage" | "disks" | "services" | "systemd" | "logs" => Ok(StudioTab::StorageServices),
        "packages" | "pacman" | "security" | "containers" => Ok(StudioTab::PackagesSecurity),
        "notifications" | "shortcuts" | "binds" | "keybinds" => {
            Ok(StudioTab::NotificationsKeybinds)
        }
        "configs" | "backup" | "system" | "audit" | "snapshots" => Ok(StudioTab::ConfigsAudit),
        _ => Err(tr(
            UiLocale::from_env(),
            "无法识别该页面。",
            "Unknown Studio page.",
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn export_preserves_native_filename_bytes() {
        let name = OsString::from_vec(b"   x&'%\\$\xff ".to_vec());
        let flag = OsString::from("--render-screenshots");
        let mut inline = flag.clone();
        inline.push("=");
        inline.push(&name);
        for args in [vec![flag, name.clone()], vec![inline]] {
            let parsed = parse_studio_os_args(args).unwrap();
            assert_eq!(parsed.render_screenshots, Some(PathBuf::from(&name)));
        }
        assert!(parse_studio_os_args([name]).is_err());
        assert_eq!(
            parse_studio_cli(["--render-screenshots=a "])
                .unwrap()
                .render_screenshots,
            Some("a ".into())
        );
    }

    #[test]
    fn reject_missing_duplicate_or_conflicting_destinations_without_echo() {
        for args in [
            vec!["--render-screenshots="],
            vec!["--render-screenshots", "--self-test"],
            vec!["--render-screenshots=x", "--render-screenshots=y"],
            vec!["--render-screenshots", " "],
            vec!["--self-test", "--render-screenshots=x"],
            vec!["--card", "\x1b[31mBAD"],
            vec!["--tab=--tab=home"],
            vec!["--card=--card=home"],
        ] {
            let message = parse_studio_cli(args).unwrap_err();
            assert!(!message.contains('\x1b') && !message.contains("BAD"));
        }
    }
}
