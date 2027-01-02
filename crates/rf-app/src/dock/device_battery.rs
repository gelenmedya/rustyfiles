//! The batteries of the connected devices in the right island: Bluetooth devices as the control centre reads them, and the known
//! devices on a USB receiver (`rf_win::hid_battery`). Off by default (`dock_device_battery`). The devices met are kept in
//! `devices.json`, which this process writes and the Settings page reads.

use std::path::PathBuf;
use std::time::Duration;

use rf_ui::IconName as L;

use crate::settings::KnownDevice;

/// How often the levels are read.
pub(crate) const EVERY: Duration = Duration::from_millis(1500);
/// The width one device takes (dock units): its symbol and its ring.
pub(super) const DEVICE_W: f32 = 52.0;
pub(super) const RING: f32 = 30.0;
/// One device with the separating line before it.
pub(super) const SLOT_W: f32 = super::right::DEVICE_SEP_W + DEVICE_W;

/// A connected device; `level` is `None` when it tells no battery.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Device {
    pub name: String,
    pub kind: &'static str,
    pub level: Option<u8>,
}

/// What a device is, guessed from its name.
fn kind_of(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["quest", "vive", "pico", "pimax", "valve index", "vision pro"]) {
        "vr"
    } else if has(&["buds", "airpods", "earbud", "freebuds", "wf-"]) {
        "earbuds"
    } else if has(&["iphone", "phone", "galaxy s", "galaxy a", "pixel", "redmi", "xiaomi"]) {
        "phone"
    } else if has(&["controller", "gamepad", "dualsense", "dualshock", "xbox", "apex", "vader"]) {
        "gamepad"
    } else if has(&["mouse", "mx master", "mx anywhere", "deathadder", "viper"]) {
        "mouse"
    } else if has(&["keyboard", "keys", "keychron"]) {
        "keyboard"
    } else if has(&["headset", "headphone", "maxwell", "arctis", "wh-", "quietcomfort", "cloud"]) {
        "headset"
    } else {
        "other"
    }
}

/// A kind as the device list writes it.
fn static_kind(kind: &str) -> &'static str {
    ["headset", "vr", "earbuds", "phone", "gamepad", "mouse", "keyboard"].into_iter().find(|k| *k == kind).unwrap_or("other")
}

pub(crate) fn icon(kind: &str) -> L {
    match kind {
        "headset" => L::Headphones,
        "vr" => L::VrHeadset,
        "earbuds" => L::Earbuds,
        "phone" => L::Smartphone,
        "gamepad" => L::Gamepad,
        "mouse" => L::Mouse,
        "keyboard" => L::Keyboard,
        _ => L::Battery,
    }
}

/// Adds the Bluetooth devices; one already listed (the same headset on its receiver) is not listed twice.
fn merge(mut list: Vec<Device>, others: Vec<Device>) -> Vec<Device> {
    for d in others {
        let name = d.name.to_lowercase();
        let twice = list.iter().any(|x| {
            let x = x.name.to_lowercase();
            x.contains(&name) || name.contains(&x)
        });
        if !twice && !name.is_empty() {
            list.push(d);
        }
    }
    list
}

/// Everything connected now (blocking: off the UI thread). Also remembers them.
pub(super) fn read() -> Vec<Device> {
    // (the person's own lines, beside the built-in list)
    let own = crate::settings::app_dir().and_then(|d| std::fs::read_to_string(d.join("devices.txt")).ok());
    let receivers = rf_win::hid_battery::read(own.as_deref())
        .into_iter()
        .map(|b| Device { kind: if b.kind.is_empty() { kind_of(&b.name) } else { static_kind(&b.kind) }, name: b.name, level: Some(b.level) })
        .collect();
    let bluetooth = rf_win::sysstatus::bluetooth::read_once()
        .devices
        .into_iter()
        .filter(|d| d.connected && d.battery.is_some())
        .map(|d| Device { kind: kind_of(&d.name), level: d.battery, name: d.name })
        .collect();
    let all = merge(receivers, bluetooth);
    let before = known();
    let after = remember(before.clone(), &all);
    if after != before {
        save(&after);
    }
    all
}

fn file() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join("devices.json"))
}

pub(crate) fn known() -> Vec<KnownDevice> {
    file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub(crate) fn save(list: &[KnownDevice]) {
    if let (Some(f), Ok(bytes)) = (file(), serde_json::to_vec_pretty(list)) {
        let _ = std::fs::write(f, bytes);
    }
}

/// The list with the devices connected now marked, the new ones added.
fn remember(mut list: Vec<KnownDevice>, found: &[Device]) -> Vec<KnownDevice> {
    for k in &mut list {
        k.connected = found.iter().any(|d| d.name == k.name);
    }
    for d in found {
        if !list.iter().any(|k| k.name == d.name) {
            list.push(KnownDevice { name: d.name.clone(), kind: d.kind.to_string(), connected: true });
        }
    }
    list
}

/// Those the dock draws: with a level, and not switched off in Settings.
pub(super) fn shown(found: &[Device], hidden: &[String]) -> Vec<Device> {
    found.iter().filter(|d| d.level.is_some() && !hidden.contains(&d.name)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_left_stays_listed_and_is_not_drawn() {
        let pad = Device { name: "Pad".into(), kind: "gamepad", level: Some(80) };
        let list = remember(Vec::new(), std::slice::from_ref(&pad));
        assert!(list[0].connected);
        let list = remember(list, &[]);
        assert_eq!(list.len(), 1);
        assert!(!list[0].connected);
        assert!(shown(&[pad], &["Pad".into()]).is_empty());
    }
}
