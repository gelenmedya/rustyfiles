//! Programs the Linux dock can open on this desktop (#4875). Look for them
//! once before GPUI starts so rendering a menu never walks PATH.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod show;
pub use show::{can_show_desktop, toggle_show_desktop};

#[derive(Default)]
struct Tools {
    show_desktop: Option<show::Backend>,
    settings: Option<PathBuf>,
    sound: Option<PathBuf>,
    mixer: bool,
    network: Option<PathBuf>,
    bluetooth: Option<PathBuf>,
    swaync: Option<PathBuf>,
    display: Option<PathBuf>,
    cast: Option<PathBuf>,
    snip: Option<PathBuf>,
}

static TOOLS: OnceLock<Tools> = OnceLock::new();
static MONITOR: OnceLock<Option<PathBuf>> = OnceLock::new();

fn paths() -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()).collect()
}

fn monitor(paths: &[PathBuf], kde: bool) -> Option<PathBuf> {
    if kde {
        first(paths, &["plasma-systemmonitor", "ksysguard", "gnome-system-monitor", "xfce4-taskmanager"])
    } else {
        first(paths, &["gnome-system-monitor", "missioncenter", "xfce4-taskmanager", "mate-system-monitor", "plasma-systemmonitor", "lxtask"])
    }
}

fn first(paths: &[PathBuf], programs: &[&str]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    programs.iter().flat_map(|name| paths.iter().map(move |dir| dir.join(name)))
        .find(|path| path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

// An installed gnome-control-center exits immediately outside these
// desktops. Do not offer its panels on Sway, for example (#4875).
fn gnome_settings(desktop: &str) -> bool {
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("gnome") || d.eq_ignore_ascii_case("unity"))
}

pub fn prepare() {
    crate::accent::prepare_dock();
    TOOLS.get_or_init(|| {
        let paths = paths();
        let kde = crate::kio::on_kde();
        let gnome = gnome_settings(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default());
        let settings = if kde {
            first(&paths, &["systemsettings", "systemsettings6", "systemsettings5"])
        } else if gnome {
            first(&paths, &["gnome-control-center", "unity-control-center"])
        } else {
            first(&paths, &["xfce4-settings-manager", "mate-control-center", "lxqt-config"])
        };
        MONITOR.get_or_init(|| monitor(&paths, kde));
        let swaync = if !kde && crate::tasklist::wayland_session() {
            first(&paths, &["swaync-client"])
        } else { None };
        let mixer = first(&paths, &["pactl"]).is_some()
            || first(&paths, &["wpctl"]).is_some() && first(&paths, &["pw-dump"]).is_some();
        let display = if kde || gnome {
            None
        } else if crate::tasklist::wayland_session() {
            first(&paths, &["wdisplays"])
        } else {
            first(&paths, &["xfce4-display-settings", "mate-display-properties", "arandr"])
        };
        let snip = if kde {
            first(&paths, &["spectacle", "flameshot"])
        } else if crate::tasklist::sway_session() {
            first(&paths, &["grimshot", "flameshot"])
        } else if !gnome && crate::tasklist::wayland_session() {
            first(&paths, &["flameshot"])
        } else {
            first(&paths, &["gnome-screenshot", "flameshot", "xfce4-screenshooter"])
        };
        Tools {
            show_desktop: show::detect(),
            settings, mixer, sound: first(&paths, &["pavucontrol"]), network: first(&paths, &["nm-connection-editor"]),
            bluetooth: first(&paths, &["blueman-manager"]), swaync, display, cast: first(&paths, &["gnome-network-displays"]), snip,
        }
    });
}

pub fn has_mixer() -> bool {
    TOOLS.get().is_some_and(|tools| tools.mixer)
}

pub fn has_snip() -> bool {
    TOOLS.get().is_some_and(|tools| tools.snip.is_some())
}

// Open a region picker after the panel has closed. Never silently capture
// the entire display when the desktop lacks a selection tool (#4875).
fn snip_args(program: &str) -> Option<&'static [&'static str]> {
    match program {
        "spectacle" => Some(&["-r"]),
        "flameshot" => Some(&["gui"]),
        "grimshot" => Some(&["copy", "area"]),
        "gnome-screenshot" => Some(&["-a", "-c"]),
        "xfce4-screenshooter" => Some(&["-r", "-c"]),
        _ => None,
    }
}

pub fn snip() -> anyhow::Result<()> {
    let path = TOOLS.get().and_then(|t| t.snip.as_ref()).ok_or_else(|| anyhow::anyhow!("no region picker"))?;
    let args = path.file_name().and_then(|n| n.to_str()).and_then(snip_args)
        .ok_or_else(|| anyhow::anyhow!("unknown region picker"))?;
    crate::shell::spawn_detached(path, args, None)
}

pub fn has_notifications() -> bool {
    crate::tasklist::has_date_menu() || TOOLS.get().is_some_and(|t| t.swaync.is_some()) || has_page("ms-settings:notifications")
}

pub fn show_notifications() -> anyhow::Result<()> {
    if crate::tasklist::toggle_date_menu() {
        return Ok(());
    }
    if let Some(client) = TOOLS.get().and_then(|t| t.swaync.as_ref())
        && std::process::Command::new(client).arg("-t").output().is_ok_and(|out| out.status.success())
    {
        return Ok(());
    }
    open_page("ms-settings:notifications")
}

/// Standalone Settings runs outside the dock process. Probe PATH on its
/// worker only once and refresh the page if a monitor was found (#4875).
pub fn prepare_system_monitor() -> bool {
    MONITOR.get().is_none() && MONITOR.get_or_init(|| monitor(&paths(), crate::kio::on_kde())).is_some()
}

pub fn system_monitor() -> Option<&'static Path> {
    MONITOR.get()?.as_deref()
}

// Translate the shared menu's page identifiers to the desktop's own panels.
// No part of the URI is ever passed to a shell or used as an argument.
fn page(tool: &str, uri: &str) -> Option<&'static str> {
    if uri == "ms-settings:" { return Some("") }
    let (gnome, plasma) = match uri {
        "ms-settings:about" => ("system", "kcm_about-distro"),
        "ms-settings:appsfeatures" => ("applications", "kcm_componentchooser"),
        "ms-settings:powersleep" | "ms-settings:batterysaver" => ("power", "kcm_powerdevilprofilesconfig"),
        "ms-settings:bluetooth" => ("bluetooth", "kcm_bluetooth"),
        "ms-settings:dateandtime" => ("system", "kcm_clock"),
        "ms-settings:notifications" => ("notifications", "kcm_notifications"),
        "ms-settings:regionlanguage" => ("keyboard", "kcm_keyboard"),
        "ms-settings:sound" | "ms-settings:apps-volume" => ("sound", "kcm_pulseaudio"),
        "ms-settings:network" => ("network", "kcm_networkmanagement"),
        "ms-settings:network-wifi" | "ms-settings:network-airplanemode" => ("wifi", "kcm_networkmanagement"),
        "ms-settings:nightlight" => ("display night-light", "kcm_nightlight"),
        "ms-settings:display" => ("display", "kcm_kscreen"),
        _ => return None,
    };
    match tool {
        "gnome-control-center" => Some(gnome),
        "systemsettings" | "systemsettings6" | "systemsettings5" => Some(plasma),
        _ => None,
    }
}

fn command(tools: &Tools, uri: &str) -> Option<(PathBuf, &'static str)> {
    if uri == "ms-settings:cast" {
        return Some((tools.cast.clone()?, ""));
    }
    if uri == "ms-settings:display" && let Some(display) = &tools.display {
        return Some((display.clone(), ""));
    }
    if uri == "ms-settings:apps-volume" && let Some(sound) = &tools.sound {
        return Some((sound.clone(), ""));
    }
    if let Some(path) = &tools.settings
        && let Some(arg) = page(path.file_name()?.to_str()?, uri)
    {
        return Some((path.clone(), arg));
    }
    let fallback = match uri {
        "ms-settings:sound" => tools.sound.as_ref()?,
        "ms-settings:network" | "ms-settings:network-wifi" => tools.network.as_ref()?,
        "ms-settings:bluetooth" => tools.bluetooth.as_ref()?,
        _ => return None,
    };
    Some((fallback.clone(), ""))
}

pub fn has_page(uri: &str) -> bool {
    TOOLS.get().is_some_and(|tools| command(tools, uri).is_some())
}

pub fn open_page(uri: &str) -> anyhow::Result<()> {
    let (path, arg) = TOOLS.get().and_then(|tools| command(tools, uri))
        .ok_or_else(|| anyhow::anyhow!("no system settings for {uri}"))?;
    crate::shell::spawn_detached(&path, arg.split_ascii_whitespace(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_cast_and_snip_use_only_installed_interactive_tools() {
        assert!(gnome_settings("ubuntu:GNOME"));
        assert!(!gnome_settings("sway"));
        assert!(!gnome_settings(""));
        assert_eq!(command(&Tools::default(), "ms-settings:cast"), None);
        assert_eq!(command(&Tools::default(), "ms-settings:display"), None);
        let tools = Tools {
            display: Some("/bin/wdisplays".into()), cast: Some("/bin/gnome-network-displays".into()), ..Default::default()
        };
        assert_eq!(command(&tools, "ms-settings:cast"), Some(("/bin/gnome-network-displays".into(), "")));
        assert_eq!(command(&tools, "ms-settings:display"), Some(("/bin/wdisplays".into(), "")));
        assert_eq!(page("systemsettings", "ms-settings:display"), Some("kcm_kscreen"));
        assert_eq!(page("gnome-control-center", "ms-settings:display"), Some("display"));
        assert_eq!(page("gnome-control-center", "ms-settings:nightlight"), Some("display night-light"));
        assert_eq!(snip_args("spectacle"), Some(["-r"].as_slice()));
        assert_eq!(snip_args("gnome-screenshot"), Some(["-a", "-c"].as_slice()));
        assert_eq!(snip_args("grimshot"), Some(["copy", "area"].as_slice()));
        let tools = Tools { bluetooth: Some("/bin/blueman-manager".into()), ..Default::default() };
        assert_eq!(command(&tools, "ms-settings:bluetooth"), Some(("/bin/blueman-manager".into(), "")));
        assert_eq!(snip_args("unknown"), None);
    }

    #[test]
    fn settings_pages_are_fixed_arguments_of_the_installed_desktop() {
        assert_eq!(page("gnome-control-center", "ms-settings:network-wifi"), Some("wifi"));
        assert_eq!(page("systemsettings", "ms-settings:sound"), Some("kcm_pulseaudio"));
        assert_eq!(page("gnome-control-center", "ms-settings:about --help"), None);
        assert_eq!(page("xfce4-settings-manager", "ms-settings:network"), None);
        let tools = Tools { sound: Some("/bin/pavucontrol".into()), ..Default::default() };
        assert_eq!(command(&tools, "ms-settings:sound"), Some(("/bin/pavucontrol".into(), "")));
        assert_eq!(command(&tools, "ms-settings:network"), None);
    }
}
