//! Show the desktop without disturbing other workspaces or tiling layouts (#4875).
use crate::dock::x11;
use anyhow::{Context, Result};

#[derive(Clone, Copy)]
pub(super) enum Backend {
    Plasma,
    X11 { root: u32, property: u32 },
}

pub(super) fn detect() -> Option<Backend> {
    if crate::tasklist::wayland_session() {
        return crate::kio::on_kde().then_some(Backend::Plasma);
    }
    let root = x11::root_window().ok()?;
    let property = x11::atom("_NET_SHOWING_DESKTOP").ok()?;
    let supported = x11::get_property_u32s(root, x11::atom("_NET_SUPPORTED").ok()?).ok()??;
    supported.contains(&property).then_some(Backend::X11 { root, property })
}

pub fn can_show_desktop() -> bool {
    // Settings can run on native GNOME Wayland while the dock uses the
    // XWayland root window. Only the dock probes the WM itself (#4875).
    if let Some(tools) = super::TOOLS.get() { return tools.show_desktop.is_some(); }
    let gnome = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').any(|d| d.eq_ignore_ascii_case("GNOME"));
    crate::kio::on_kde() || (gnome || !crate::tasklist::wayland_session()) && std::env::var_os("DISPLAY").is_some_and(|s| !s.is_empty())
}

fn opposite(state: &[u32]) -> Option<u32> {
    match state { [0] => Some(1), [1] => Some(0), _ => None }
}

fn toggle_x11(root: u32, property: u32) -> Result<()> {
    let next = x11::get_property_u32s(root, property)?.as_deref().and_then(opposite).context("missing X11 desktop state")?;
    x11::send_root_message(root, property, [next, 0, 0, 0, 0])
}

pub fn toggle_show_desktop() {
    let Some(backend) = super::TOOLS.get().and_then(|t| t.show_desktop) else { return };
    crate::sta::run(move |_| match backend {
        Backend::Plasma => crate::tasklist::toggle_plasma_desktop(),
        Backend::X11 { root, property } => {
            if let Err(e) = toggle_x11(root, property) { log::debug!("dock: could not toggle the desktop: {e:#}"); }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_desktop_state_can_be_toggled() {
        assert_eq!(opposite(&[0]), Some(1));
        assert_eq!(opposite(&[1]), Some(0));
        assert_eq!(opposite(&[2]), None);
        assert_eq!(opposite(&[]), None);
        assert_eq!(opposite(&[0, 1]), None);
    }
}
