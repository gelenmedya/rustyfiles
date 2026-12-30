//! Brightness through GNOME Settings Daemon and Plasma 6 PowerDevil (#4875).
use crate::dbus::{Message, Reader, SessionBus, Writer};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the slider draws the brightness from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct BrightnessSnapshot {
    pub available: bool,
    pub min: u32,
    pub value: u32,
    pub max: u32,
}

impl BrightnessSnapshot {
    pub fn fraction(&self) -> f32 {
        to_fraction(self.min, self.value, self.max)
    }
    pub fn value_at(&self, fraction: f32) -> u32 {
        from_fraction(self.min, self.max, fraction)
    }
}

pub fn to_fraction(min: u32, value: u32, max: u32) -> f32 {
    if max <= min {
        return 0.0;
    }
    (value.clamp(min, max) - min) as f32 / (max - min) as f32
}

pub fn from_fraction(min: u32, max: u32, fraction: f32) -> u32 {
    if max <= min {
        return min;
    }
    let f = if fraction.is_nan() { 0.0 } else { fraction.clamp(0.0, 1.0) };
    min + (f * (max - min) as f32).round() as u32
}

pub fn primary_first<T: PartialEq + Copy>(all: Vec<T>, primary: T) -> Vec<T> {
    let mut out: Vec<T> = all.iter().copied().filter(|m| *m == primary).take(1).collect();
    out.extend(all.into_iter().filter(|m| *m != primary));
    out
}

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const GNOME: &str = "org.gnome.SettingsDaemon.Power";
const SCREEN: &str = "org.gnome.SettingsDaemon.Power.Screen";
const POWER: &str = "/org/gnome/SettingsDaemon/Power";
const PLASMA: &str = "org.kde.ScreenBrightness";
const DISPLAY: &str = "org.kde.ScreenBrightness.Display";
const DISPLAYS: &str = "/org/kde/ScreenBrightness";

fn get(bus: &mut SessionBus, dest: &str, path: &str, interface: &str, key: &str) -> Option<Message> {
    let mut args = Writer::new();
    args.string(interface);
    args.string(key);
    let id = bus.send_call(dest, path, PROPERTIES, "Get", Some("ss"), &args.into_bytes()).ok()?;
    let reply = bus.wait_reply(id).ok()?;
    (reply.signature.as_deref() == Some("v")).then_some(reply)
}

fn number(body: &[u8], le: bool, ty: &str) -> Option<u32> {
    let mut r = Reader::new(body, le);
    (r.signature()? == ty).then_some(())?;
    let n = r.u32()?;
    (n <= i32::MAX as u32).then_some(n)
}

fn display_path(name: &str) -> Option<String> {
    (!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')).then(|| format!("{DISPLAYS}/{name}"))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Screen {
    owner: String,
    // GNOME exposes one percentage. Plasma has a separate range and object for each output.
    plasma: Option<String>,
    level: BrightnessSnapshot,
}

impl Screen {
    fn new(owner: &str, plasma: Option<String>, value: u32, max: u32) -> Option<Self> {
        if max == 0 || value > max {
            return None;
        }
        Some(Self { owner: owner.to_owned(), plasma, level: BrightnessSnapshot { available: true, min: 0, value, max } })
    }

    fn write(&self, bus: &mut SessionBus, value: u32) -> Option<()> {
        let value = value.min(self.level.max);
        let mut args = Writer::new();
        let id = if let Some(path) = &self.plasma {
            args.u32(value);
            args.u32(1); // No second on-screen indicator over the slider.
            bus.send_call(&self.owner, path, DISPLAY, "SetBrightness", Some("iu"), &args.into_bytes())
        } else {
            args.string(SCREEN);
            args.string("Brightness");
            args.signature("i");
            args.u32(value);
            bus.send_call(&self.owner, POWER, PROPERTIES, "Set", Some("ssv"), &args.into_bytes())
        }.ok()?;
        bus.wait_reply(id).ok()?;
        Some(())
    }
}

/// PowerDevil exposes external screens independently. GNOME only has the laptop panel.
pub fn supports_external() -> bool {
    crate::kio::on_kde()
}

fn read(bus: &mut SessionBus, external: bool) -> Option<Vec<Screen>> {
    if !supports_external() {
        let dest = bus.name_owner(GNOME)?;
        let r = get(bus, &dest, POWER, SCREEN, "Brightness")?;
        // GNOME returns a signed -1 on a machine without a backlight.
        return Some(vec![Screen::new(&dest, None, number(&r.body, r.le, "i")?, 100)?]);
    }
    let dest = bus.name_owner(PLASMA)?;
    let r = get(bus, &dest, DISPLAYS, PLASMA, "DisplaysDBusNames")?;
    let mut names = Reader::new(&r.body, r.le);
    if names.signature()? != "as" { return None; }
    let mut screens = Vec::new();
    for name in names.string_array()?.into_iter().take(16) {
        let Some(path) = display_path(&name) else { continue };
        let mut field = |key, ty| {
            let r = get(bus, &dest, &path, DISPLAY, key)?;
            number(&r.body, r.le, ty)
        };
        if !external && field("IsInternal", "b") != Some(1) { continue; }
        if let (Some(max), Some(value)) = (field("MaxBrightness", "i"), field("Brightness", "i"))
            && let Some(screen) = Screen::new(&dest, Some(path), value, max)
        {
            screens.push(screen);
        }
    }
    Some(screens)
}

#[derive(Default)]
struct State {
    screens: Vec<Screen>,
    pending: Vec<(Screen, u32)>,
}

impl State {
    // Bind a drag to the screen that was shown, even if another one takes
    // its index before the worker runs. Keep only its latest position.
    fn set(&mut self, index: usize, value: u32) {
        let Some(screen) = self.screens.get(index) else { return };
        if let Some((_, next)) = self.pending.iter_mut().find(|(s, _)| s.owner == screen.owner && s.plasma == screen.plasma) {
            *next = value;
        } else {
            self.pending.push((screen.clone(), value));
        }
    }
}

pub struct Screens {
    state: Arc<Mutex<State>>,
    wake: crossbeam_channel::Sender<()>,
}

impl Screens {
    pub fn set(&self, index: usize, value: u32) {
        if let Ok(mut state) = self.state.lock() {
            state.set(index, value);
            let _ = self.wake.try_send(());
        }
    }
}

/// Only the open control centre needs changes from the laptop's brightness keys.
/// Never hold the slider's lock while waiting for a desktop service (#4875).
pub fn open_all(external: bool, callback: impl Fn(&[BrightnessSnapshot]) + Send + 'static) -> Screens {
    let (wake, requests) = crossbeam_channel::bounded(1);
    let state = Arc::new(Mutex::new(State::default()));
    let shared = state.clone();
    let _ = std::thread::Builder::new().name("rf-backlight".into()).spawn(move || {
        let Ok(mut bus) = SessionBus::connect() else { callback(&[]); return };
        let mut first = true;
        loop {
            let Ok(mut data) = shared.lock() else { break };
            let changes = std::mem::take(&mut data.pending);
            drop(data);
            let changed = !changes.is_empty();
            for (screen, value) in changes {
                let _ = screen.write(&mut bus, value);
            }
            let screens = read(&mut bus, external).unwrap_or_default();
            let levels: Vec<_> = screens.iter().map(|s| s.level).collect();
            let Ok(mut data) = shared.lock() else { break };
            let notify = first || changed || data.screens != screens;
            data.screens = screens;
            drop(data);
            if notify { callback(&levels); }
            first = false;
            match requests.recv_timeout(Duration::from_secs(if levels.is_empty() { 5 } else { 1 })) {
                Ok(()) => std::thread::sleep(Duration::from_millis(25)),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    Screens { state, wake }
}

pub struct Brightness(Screens);

impl Brightness {
    pub fn set(&self, value: u32) {
        self.0.set(0, value);
    }
}

pub fn open(callback: impl Fn(&BrightnessSnapshot) + Send + 'static) -> Brightness {
    Brightness(open_all(false, move |screens| callback(&screens.first().copied().unwrap_or_default())))
}

pub fn read_once() -> BrightnessSnapshot {
    SessionBus::connect().ok().and_then(|mut bus| read(&mut bus, false))
        .and_then(|screens| screens.first().map(|s| s.level)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_backlights_are_not_full_or_empty_sliders() {
        let encoded = |n: u32| {
            let mut w = Writer::new();
            w.signature("i");
            w.u32(n);
            w.into_bytes()
        };
        assert_eq!(number(&encoded(73), true, "i"), Some(73));
        assert_eq!(number(&encoded(u32::MAX), true, "i"), None);
        assert_eq!(number(&encoded(1), true, "b"), None);
        assert_eq!(number(&encoded(1)[..6], true, "i"), None);
        assert_eq!(number(&[1, b'i', 0, 0, 0, 0, 0, 74], false, "i"), Some(74));
        assert!(Screen::new(":1.3", None, 101, 100).is_none());
        assert!(Screen::new(":1.3", None, 0, 0).is_none());
        assert!(Screen::new(":1.3", None, 0, 100).is_some());
    }

    #[test]
    fn plasma_outputs_keep_their_own_scale_and_the_last_drag_value() {
        assert!(display_path("../display1").is_none());
        assert!(display_path("").is_none());
        let a = Screen::new(":1.9", display_path("display1"), 150, 600).unwrap();
        let b = Screen::new(":1.9", display_path("display2"), 3, 10).unwrap();
        assert_eq!(a.level.fraction(), 0.25);
        assert_eq!(a.level.value_at(0.75), 450);
        let mut state = State { screens: vec![a.clone(), b.clone()], ..State::default() };
        state.set(0, 60);
        state.set(0, 450);
        state.set(9, 10);
        state.screens.remove(0);
        state.set(0, 8);
        assert_eq!(state.pending, [(a, 450), (b, 8)]);
    }
}
