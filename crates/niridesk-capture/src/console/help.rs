//! Human command reference. Keep switch spellings in sync across locales.
//! Internal launch receipts are intentionally absent from the public help.

use niridesk_capture::CLI_HELP_TEXT;
use niridesk_design::{UiLocale, tr};

pub(crate) fn help(locale: UiLocale) -> &'static str {
    tr(locale, ZH, CLI_HELP_TEXT)
}

const ZH:&str="\
niridesk-capture  截图、标注、贴图、文字识别、二维码和录屏

用法
  niridesk-capture region [--annotate] [--ocr] [--qr] [--pin] [--copy] [--save [路径]] [--no-copy-text] [--json] [--output <显示器>] [--cursor] [--lang <语言>]
  niridesk-capture screen [--qr] [--pin] [--copy] [--save [路径]] [--no-copy-text] [--json] [--output <显示器>] [--cursor]
  niridesk-capture window [--pick] [--qr] [--pin] [--copy] [--save [路径]] [--no-copy-text] [--json] [--cursor]
  niridesk-capture edit <图片> [--output <路径>] [--copy] [--qr] [--pin] [--no-copy-text] [--json]
  niridesk-capture pin <图片> [--opacity <透明度>] [--scale <缩放>] [--no-copy-text] [--json]
  niridesk-capture record [--target <来源>] [--fps <帧率>] [--codec <编码>] [--audio <声音>] [--output <文件>] [--cursor|--no-cursor] [--check] [--json]
  niridesk-capture --self-test [--json]

选项
  --target <来源>   当前显示器 screen、显示接口名、系统选择器 portal 或窗口选择器 focused
  --fps <帧率>      每秒 1 至 240 帧，默认 60 帧
  --codec <编码>    优先使用 auto、av1、hevc 或 h264，默认自动选择
  --audio <声音>    静音 none、桌面 desktop、麦克风 mic 或两者 both，默认桌面声音
  --no-cursor       录屏时隐藏指针
  --check           检查编码器和共享功能，不启动录制
  --pick            单击要截图的窗口，按退出键取消。默认复制并保存
  --annotate        选区后显示标注和隐私遮挡工具
  --ocr             离线识别文字，默认复制结果
  --qr              离线识别二维码或条码，默认复制内容
  --no-copy-text    关闭文字和二维码的自动复制，仍可复制图片或输出 JSON
  --pin             将图片置顶为浮动贴图
  --opacity <值>    贴图透明度，可填 0.25 到 1 或 25% 到 100%
  --scale <值>      贴图缩放，可填 0.25 到 4 或 25% 到 400%
  --copy            复制最终图片，跳过文字自动复制
  --save [路径]     安全保存图片，默认保存到图片目录下的截图文件夹
  --output <值>     指定显示器、编辑后的图片路径或新录屏文件的 .mp4 路径
  --cursor          截图或录屏时显示指针
  --lang <语言>     文字识别语言，默认尝试简体中文和英语
  --json            以 JSON 格式输出结果
  --self-test       无需显示器即可执行自检
  -h, --help        显示帮助
  -V, --version     显示版本
";

#[cfg(test)]
#[test]
fn public_switches_and_subcommands_match() {
    use std::collections::BTreeSet;
    fn flags(text: &str) -> BTreeSet<&str> {
        text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .filter(|word| word.starts_with("--"))
            .collect()
    }
    assert_eq!(flags(help(UiLocale::ZhCn)), flags(help(UiLocale::EnUs)));
    assert!(!help(UiLocale::EnUs).chars().any(|c|('\u{3400}'..='\u{9fff}').contains(&c)));
    for locale in UiLocale::ALL {
        for sub in ["region", "screen", "window", "edit", "pin", "record"] {
            assert!(help(locale).contains(&format!("niridesk-capture {sub} ")));
        }
    }
}
