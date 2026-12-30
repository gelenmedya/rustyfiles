//! Desktop quick controls for the dock (#4875). Reads and writes run on
//! workers. A missing service or a read-only preference gets no button.

use super::{output_of, run_silent};
use crate::dbus::{Reader, SessionBus, Writer};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemToggles {
    pub dark: Option<bool>,
    pub awake: Option<bool>,
    pub power: Option<PowerMode>,
}

// Follow desktop changes while the panel is open. The helpers can block,
// so keep them off both the interface and the input-device watcher (#4875).
pub fn subscribe(callback: impl Fn(&SystemToggles) + Send + Sync + 'static) -> super::Subscription {
    super::Subscription::poll(|_| std::time::Duration::from_secs(3), read, callback)
}

pub fn read() -> SystemToggles {
    SystemToggles {
        dark: theme().map(|(dark, _)| dark),
        awake: idle(None),
        power: modes().map(|(current, _)| current),
    }
}

impl PowerMode {
    fn name(self) -> &'static str {
        match self {
            Self::Efficiency => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }
}

// Hardware without a performance profile still offers the other two.
fn profiles(list: &str) -> Option<(PowerMode, PowerMode)> {
    use PowerMode::*;
    let mut current = None;
    let mut available = Vec::new();
    for mode in [Efficiency, Balanced, Performance] {
        for line in list.lines().map(str::trim) {
            if line.trim_start_matches('*').trim_start().strip_suffix(':') == Some(mode.name()) {
                available.push(mode);
                if line.starts_with('*') { current = Some(mode); }
                break;
            }
        }
    }
    let current = current.filter(|_| available.len() >= 2)?;
    let index = available.iter().position(|&m| m == current)?;
    Some((current, available[(index + 1) % available.len()]))
}

fn modes() -> Option<(PowerMode, PowerMode)> {
    profiles(&output_of(&["powerprofilesctl", "list"])?)
}

pub fn cycle_power() {
    if let Some((_, next)) = modes() {
        run_silent(&["powerprofilesctl", "set", next.name()]);
    }
}

// Only switch between two installed variants of the user's own scheme.
// Replacing a custom Plasma scheme with Breeze would lose their choice.
fn plasma_pair(list: &str) -> Option<(bool, String)> {
    let mut schemes = list.lines().filter_map(|line| line.trim().strip_prefix("* "));
    let current = schemes.clone().find_map(|s| s.strip_suffix(" (current color scheme)"))?;
    let (dark, next) = if let Some(base) = current.strip_suffix("Dark") {
        (true, format!("{base}Light"))
    } else {
        (false, format!("{}Dark", current.strip_suffix("Light")?))
    };
    (!next.starts_with('-') && schemes.any(|s| s == next)).then_some((dark, next))
}

const INTERFACE: &str = "org.gnome.desktop.interface";
const SCHEME: &str = "color-scheme";
const PLASMA: &str = "plasma-apply-colorscheme";

fn theme() -> Option<(bool, String)> {
    if crate::kio::on_kde() {
        return plasma_pair(&output_of(&[PLASMA, "--list-schemes"])?);
    }
    let gnome = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|s| s.split(':').any(|d| d.eq_ignore_ascii_case("GNOME")));
    if !gnome || output_of(&["gsettings", "writable", INTERFACE, SCHEME])?.trim() != "true" {
        return None;
    }
    match output_of(&["gsettings", "get", INTERFACE, SCHEME])?.trim() {
        "'prefer-dark'" => Some((true, "default".into())),
        "'prefer-light'" | "'default'" => Some((false, "prefer-dark".into())),
        _ => None,
    }
}

pub fn toggle_dark() {
    if let Some((_, next)) = theme() {
        if crate::kio::on_kde() {
            run_silent(&[PLASMA, &next]);
        } else {
            run_silent(&["gsettings", "set", INTERFACE, SCHEME, &next]);
        }
        // The first change can create the dconf/keyfile directory after
        // the dock installed its watches.
        crate::accent::refresh_dock();
    }
}

#[derive(Clone, Copy)]
struct Service {
    name: &'static str,
    path: &'static str,
    release: &'static str,
}

const IDLE: Service = Service {
    name: "org.freedesktop.ScreenSaver", path: "/org/freedesktop/ScreenSaver", release: "UnInhibit",
};
const GNOME: Service = Service {
    name: "org.gnome.SessionManager", path: "/org/gnome/SessionManager", release: "Uninhibit",
};

// Inhibitors are tied to the caller's unique bus name. Keep that connection
// across panel closes; even a crash releases our own request on disconnect.
struct Hold {
    bus: SessionBus,
    service: Service,
    owner: String,
    cookie: u32,
}

impl Hold {
    fn acquire(mut bus: SessionBus, service: Service, owner: String) -> Option<Self> {
        let mut args = Writer::new();
        let gnome = service.name == GNOME.name;
        args.string("rustyfiles");
        if gnome { args.u32(0); }
        args.string("Keep awake");
        if gnome { args.u32(8); } // Inhibit idle, never an explicit suspend or logout.
        let signature = if gnome { "susu" } else { "ss" };
        let id = bus.send_call(&owner, service.path, service.name, "Inhibit", Some(signature), &args.into_bytes()).ok()?;
        let reply = bus.wait_reply(id).ok()?;
        let cookie = Reader::new(&reply.body, reply.le).u32()?;
        Some(Self { bus, service, owner, cookie })
    }

    fn release(mut self) {
        let mut args = Writer::new();
        args.u32(self.cookie);
        let s = self.service;
        if let Ok(id) = self.bus.send_call(&self.owner, s.path, s.name, s.release, Some("u"), &args.into_bytes()) {
            let _ = self.bus.wait_reply(id);
        }
    }
}

fn idle(request: Option<bool>) -> Option<bool> {
    static HOLD: Mutex<Option<Hold>> = Mutex::new(None);
    let mut hold = HOLD.lock().ok()?;
    if let Some(mut running) = hold.take()
        && running.bus.name_owner(running.service.name).as_ref() == Some(&running.owner)
    {
        if request == Some(false) {
            running.release();
            return Some(false);
        }
        *hold = Some(running);
        return Some(true);
    }
    for service in [IDLE, GNOME] {
        let mut bus = SessionBus::connect().ok()?;
        let Some(owner) = bus.name_owner(service.name) else { continue };
        if request != Some(true) { return Some(false); }
        if let Some(running) = Hold::acquire(bus, service, owner) {
            *hold = Some(running);
            return Some(true);
        }
    }
    None
}

pub fn set_awake(on: bool) {
    let _ = idle(Some(on));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_switch_skips_unsupported_profiles_and_unavailable_services() {
        use PowerMode::*;
        assert_eq!(profiles("  performance:\n* balanced:\n    Driver: foo\n  power-saver:"), Some((Balanced, Performance)));
        assert_eq!(profiles("* performance:\n  balanced:\n  power-saver:"), Some((Performance, Efficiency)));
        assert_eq!(profiles("* balanced:\n  power-saver:"), Some((Balanced, Efficiency)));
        assert_eq!(profiles("  balanced:\n* power-saver:"), Some((Efficiency, Balanced)));
        assert_eq!(profiles("* balanced:\n    Degraded: no"), None);
        assert_eq!(profiles("  balanced:\n  power-saver:"), None);
    }

    #[test]
    fn plasma_leaves_custom_schemes_alone_without_an_installed_counterpart() {
        assert_eq!(plasma_pair(" * BreezeLight\n * BreezeDark (current color scheme)"), Some((true, "BreezeLight".into())));
        assert_eq!(plasma_pair(" * MistLight (current color scheme)\n * MistDark"), Some((false, "MistDark".into())));
        assert_eq!(plasma_pair(" * BreezeLight\n * MistDark (current color scheme)"), None);
        assert_eq!(plasma_pair(" * Aurora (current color scheme)\n * BreezeDark"), None);
    }
}
