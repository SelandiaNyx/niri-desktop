//! Closed list of publishable appearance files. No arbitrary path, command,
//! wildcard or editor request is accepted. A group organizes the chooser,
//! never broadens the scope of an individual consent.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum App {
    Niri,
    Alacritty,
    Gtk3,
    Gtk4,
    Qt,
    Kde,
    Btop,
    Cava,
    Mpv,
    Fish,
    Nvim,
    Yazi,
    Fcitx5,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Location {
    Config,
    Data,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Format {
    Whole,
    Ini,
    Btop,
    Block,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    app: App,
    location: Location,
    name: &'static str,
    pub(super) format: Format,
}
impl Target {
    const fn new(app: App, location: Location, name: &'static str, format: Format) -> Self {
        Self {
            app,
            location,
            name,
            format,
        }
    }
    pub fn app(self) -> App {
        self.app
    }
    pub fn location(self) -> Location {
        self.location
    }
    pub fn relative(self) -> &'static str {
        self.name
    }
    pub fn script(self) -> bool {
        matches!(self.app, App::Fish | App::Nvim)
    }
    pub(super) fn record(self) -> String {
        self.name.replace('/', "-")
    }
    pub(super) fn required_asset(self) -> Option<&'static str> {
        match self.name {
            "btop/btop.conf" => Some("btop/themes/niridesk.theme"),
            "qt6ct/qt6ct.conf" => Some("qt6ct/colors/niridesk.conf"),
            _ => None,
        }
    }
}

use {
    App::*,
    Format::{Block, Ini, Whole},
    Location::*,
};

pub const TARGETS: &[Target] = &[
    Target::new(Niri, Config, "niri/theme/theme.kdl", Whole),
    Target::new(Alacritty, Config, "niri/theme/alacritty.toml", Whole),
    Target::new(Gtk3, Config, "gtk-3.0/settings.ini", Ini),
    Target::new(Gtk4, Config, "gtk-4.0/settings.ini", Ini),
    Target::new(Gtk3, Config, "gtk-3.0/gtk.css", Whole),
    Target::new(Gtk4, Config, "gtk-4.0/gtk.css", Whole),
    Target::new(Gtk3, Data, "themes/NiriDesk-Dark/gtk-3.0/gtk.css", Whole),
    Target::new(Gtk3, Data, "themes/NiriDesk-Light/gtk-3.0/gtk.css", Whole),
    Target::new(Gtk4, Data, "themes/NiriDesk-Dark/gtk-4.0/gtk.css", Whole),
    Target::new(Gtk4, Data, "themes/NiriDesk-Light/gtk-4.0/gtk.css", Whole),
    Target::new(Qt, Config, "qt6ct/colors/niridesk.conf", Whole),
    Target::new(Qt, Config, "qt6ct/qt6ct.conf", Ini),
    Target::new(Kde, Config, "kdeglobals", Ini),
    Target::new(Btop, Config, "btop/themes/niridesk.theme", Whole),
    Target::new(Btop, Config, "btop/btop.conf", Format::Btop),
    Target::new(Cava, Config, "cava/themes/niridesk", Whole),
    Target::new(Mpv, Config, "mpv/mpv.conf", Block),
    Target::new(Mpv, Config, "mpv/script-opts/osc.conf", Block),
    Target::new(Fish, Config, "fish/conf.d/niridesk_theme.fish", Whole),
    Target::new(Nvim, Config, "nvim/lua/niridesk_palette.lua", Whole),
    Target::new(Yazi, Config, "yazi/theme.toml", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/panel.svg", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/highlight.svg", Whole),
    Target::new(
        Fcitx5,
        Data,
        "fcitx5/themes/niridesk/menu-highlight.svg",
        Whole,
    ),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/prev.svg", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/next.svg", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/arrow.svg", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/check.svg", Whole),
    Target::new(Fcitx5, Data, "fcitx5/themes/niridesk/theme.conf", Whole),
];
