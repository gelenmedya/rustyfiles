//! Linux sources for the dock's sound, connection and battery indicators.
//! Read system files and run desktop tools on workers. Other status categories
//! report unavailable unless the desktop has a working implementation.

pub use self::bluetooth::{BluetoothSnapshot, Device as BluetoothDevice, Pace as BluetoothPace};
pub use self::media::{MediaSession, Transport};
pub use self::network::{Link, NetworkGlyph, NetworkSnapshot, Reach};
pub use self::power::BatterySnapshot;
pub use self::radio::{Kind as RadioKind, Power as RadioPower};
pub use self::toggles::PowerMode;
pub use self::wifi::{Listing, Network as WifiNetwork, Standard as WifiStandard, Wifi, WifiSnapshot};

/// A watcher thread started by a subscription; dropping it stops the thread at its next wait.
pub struct Subscription {
    wake: Option<crossbeam_channel::Sender<()>>,
}

impl Subscription {
    pub(crate) fn none() -> Subscription {
        Subscription { wake: None }
    }

    /// Coalesce refresh requests while a worker is busy. Dropping the last
    /// sender disconnects it even when it has a long retry delay.
    pub fn refresh(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(());
        }
    }

    /// Polls `read` on a thread of its own, calls `callback` at once and whenever the value changes, and stops when the
    /// subscription is dropped. Nothing runs on the caller's thread.
    fn poll<T, F, C>(every: impl Fn(&T) -> std::time::Duration + Send + 'static, mut read: F, callback: C) -> Subscription
    where
        T: PartialEq + Send + 'static,
        F: FnMut() -> T + Send + 'static,
        C: Fn(&T) + Send + Sync + 'static,
    {
        let (wake, requests) = crossbeam_channel::bounded::<()>(1);
        let spawned = std::thread::Builder::new().name("rf-sysstatus".into()).spawn(move || {
            let mut last = read();
            callback(&last);
            loop {
                match requests.recv_timeout(every(&last)) {
                    Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
                let next = read();
                if next != last {
                    last = next;
                    callback(&last);
                }
            }
        });
        match spawned {
            Ok(_) => Subscription { wake: Some(wake) },
            Err(e) => {
                log::debug!("sysstatus: the watcher thread could not start: {e}");
                Subscription::none()
            }
        }
    }
}

#[cfg(test)]
mod subscription_tests {
    use super::Subscription;
    use std::time::Duration;

    #[test]
    fn a_panel_can_wake_a_sleeping_reader_and_drop_disconnects_it() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut count = 0u8;
        let sub = Subscription::poll(|_| Duration::from_secs(60), move || {
            count += 1;
            count
        }, move |n| { let _ = tx.send(*n); });
        let wait = Duration::from_secs(3);
        assert_eq!(rx.recv_timeout(wait), Ok(1));
        sub.refresh();
        assert_eq!(rx.recv_timeout(wait), Ok(2));
        drop(sub);
        assert_eq!(rx.recv_timeout(wait), Err(crossbeam_channel::RecvTimeoutError::Disconnected));
    }
}

/// Runs a command with silent stdio and returns its stdout when it exits successfully.
fn output_of(args: &[&str]) -> Option<String> {
    let (program, rest) = args.split_first()?;
    let out = std::process::Command::new(program)
        // Keep field names and decimal separators stable in command output.
        .env("LC_ALL", "C")
        .args(rest)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Runs a command for its success only, never waiting on its output.
fn run_silent(args: &[&str]) -> bool {
    let Some((program, rest)) = args.split_first() else { return false };
    std::process::Command::new(program)
        .args(rest)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

mod wireless;
pub(crate) mod wired;
mod bluez;
pub(crate) mod mixer;

pub mod radio {
    /// A radio the machine can switch.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        WiFi,
        Bluetooth,
    }

    /// Where a radio is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Power {
        #[default]
        Off,
        On,
        /// Turned off by a hardware switch or a policy: it cannot be turned on from here.
        Disabled,
    }

    /// What a press on a radio's button asks for: on when it is off, off when it is on, nothing when it cannot be switched.
    pub fn toggled(now: Power) -> Option<bool> {
        match now {
            Power::Off => Some(true),
            Power::On => Some(false),
            Power::Disabled => None,
        }
    }

    pub fn read_once(kind: Kind) -> Option<Power> {
        match kind {
            Kind::WiFi => super::wireless::power(),
            Kind::Bluetooth => super::bluez::power(),
        }
    }

    pub fn set(kind: Kind, on: bool) {
        std::thread::spawn(move || match kind {
            Kind::WiFi => super::wireless::enable(on),
            Kind::Bluetooth => super::bluez::enable(on),
        });
    }
}

pub mod audio {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::Subscription;

    /// One output device.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Device {
        pub id: String,
        pub name: String,
        /// The one the system plays to now.
        pub default: bool,
    }

    /// What the interface draws the sound from.
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct AudioSnapshot {
        pub available: bool,
        pub volume: f32,
        pub muted: bool,
        pub steps: u32,
        pub device: String,
        pub devices: Vec<Device>,
    }

    fn clamp01(v: f32) -> f32 {
        if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
    }

    /// The slider's position (0.0 to 1.0) for a volume.
    pub fn volume_to_slider(volume: f32) -> f32 {
        clamp01(volume)
    }

    // PipeWire and PulseAudio take whole percentages including both 0 and
    // 100. Reporting 100 positions made the slider skip 50% (#4875).
    const PERCENT_POSITIONS: u32 = 101;

    fn volume_parts(steps: u32) -> f32 {
        if steps >= 2 { (steps - 1).min(100) as f32 } else { 100.0 }
    }

    /// The volume to ask the endpoint for when the slider is at `fraction`.
    pub fn slider_to_volume(fraction: f32, steps: u32) -> f32 {
        let parts = volume_parts(steps);
        (clamp01(fraction) * parts).round() / parts
    }

    /// A small turn of the wheel must reach the next level even when the
    /// device has fewer levels than the dock's configured wheel step needs.
    pub fn step_towards(now: f32, wanted: f32, steps: u32) -> f32 {
        let to = slider_to_volume(wanted, steps);
        let from = slider_to_volume(now, steps);
        if to != from || wanted == now { return to; }
        slider_to_volume(from + (wanted - now).signum() / volume_parts(steps), steps)
    }

    /// The volume as a whole percent.
    pub fn percent(volume: f32) -> u8 {
        (clamp01(volume) * 100.0).round() as u8
    }

    /// Which symbol the right island and the panel's slider show.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum VolumeGlyph {
        Unavailable,
        Muted,
        Silent,
        Low,
        High,
    }

    pub fn glyph(s: &AudioSnapshot) -> VolumeGlyph {
        if !s.available {
            return VolumeGlyph::Unavailable;
        }
        if s.muted {
            return VolumeGlyph::Muted;
        }
        match percent(s.volume) {
            0 => VolumeGlyph::Silent,
            p if p <= 50 => VolumeGlyph::Low,
            _ => VolumeGlyph::High,
        }
    }

    fn interval(last: &AudioSnapshot) -> Duration {
        // An unavailable service can otherwise cost two wpctl and two pactl
        // processes every second. Opening the panel wakes this worker early.
        Duration::from_secs(if last.available { 1 } else { 15 })
    }

    static OUTPUT: Mutex<Option<AudioSnapshot>> = Mutex::new(None);
    static INPUT: Mutex<Option<AudioSnapshot>> = Mutex::new(None);

    fn parse_wpctl_volume(text: &str) -> Option<(f32, bool)> {
        let line = text.lines().next()?.trim();
        let rest = line.strip_prefix("Volume:")?.trim();
        let volume: f32 = rest.split_whitespace().next()?.parse().ok()?;
        if !volume.is_finite() {
            return None;
        }
        let muted = rest.split_whitespace().any(|s| s.trim_matches(['[', ']']).eq_ignore_ascii_case("muted"));
        Some((clamp01(volume), muted))
    }

    fn parse_pactl_volume(text: &str) -> Option<f32> {
        let after = text.split_once('/')?.1.trim_start();
        let percent = after.split_once('%')?.0.trim().parse::<f32>().ok()?;
        percent.is_finite().then(|| clamp01(percent / 100.0))
    }

    fn parse_pactl_mute(text: &str) -> bool {
        text.to_ascii_lowercase().contains("mute: yes")
    }

    fn snapshot_for(devices: Vec<Device>, level: Option<(f32, bool)>) -> AudioSnapshot {
        let device = devices.iter().find(|d| d.default).map(|d| d.name.clone()).unwrap_or_default();
        let Some((volume, muted)) = level else {
            return AudioSnapshot { devices, device, ..Default::default() };
        };
        AudioSnapshot { available: true, volume, muted, steps: PERCENT_POSITIONS, device, devices }
    }

    // wpctl marks the default node with a star. Read only the Audio group so
    // video devices and per-application streams never become output choices.
    fn wp_status(text: &str, output: bool) -> Option<AudioSnapshot> {
        let heading = if output { "Sinks:" } else { "Sources:" };
        let mut devices = Vec::new();
        let mut level = None;
        let mut section = false;
        let mut found = false;
        for line in text.lines().skip_while(|s| s.trim() != "Audio").skip(1) {
            let line = line.trim_start_matches(|c: char| c.is_whitespace() || "│├─└|+-".contains(c));
            if matches!(line, "Video" | "Settings") {
                break;
            }
            if line.ends_with(':') {
                section = line == heading;
                found |= section;
                continue;
            }
            if !section { continue }
            let default = line.starts_with('*');
            let Some((id, rest)) = line.trim_start_matches('*').trim_start().split_once('.') else { continue };
            let Ok(id) = id.parse::<u32>() else { continue };
            let (name, volume) = rest.rsplit_once("[vol:").unwrap_or((rest, ""));
            if default {
                level = parse_wpctl_volume(&format!("Volume: {}", volume.trim_end_matches(']')));
            }
            devices.push(Device { id: format!("wp:{id}"), name: name.trim().to_string(), default });
        }
        // With no microphone wpctl can resolve @DEFAULT_AUDIO_SOURCE@ to the
        // output monitor. Do not give a microphone slider control of a speaker.
        found.then(|| snapshot_for(devices, level))
    }

    fn pa_status(text: &str, selected: &str, output: bool) -> Option<AudioSnapshot> {
        let rows: Vec<serde_json::Value> = serde_json::from_str(text).ok()?;
        let mut devices = Vec::new();
        let mut level = None;
        for row in rows {
            let (Some(index), Some(name)) = (row["index"].as_u64(), row["name"].as_str()) else { continue };
            if !output && name.ends_with(".monitor") { continue }
            let default = name == selected.trim();
            if default {
                let volume = row["volume"].as_object()?.values().next()?["value_percent"].as_str()?;
                let percent = volume.trim_end_matches('%').parse::<f32>().ok()?;
                level = Some((clamp01(percent / 100.), row["mute"].as_bool()?));
            }
            let shown = row["description"].as_str().filter(|s| !s.is_empty()).unwrap_or(name);
            devices.push(Device { id: format!("pa:{index}"), name: shown.to_string(), default });
        }
        Some(snapshot_for(devices, level))
    }

    fn read_channel_with(output: bool, run: &dyn Fn(&[&str]) -> Option<String>) -> AudioSnapshot {
        let (wpctl_entity, pactl_kind, pactl_entity) = if output {
            ("@DEFAULT_AUDIO_SINK@", "sink", "@DEFAULT_SINK@")
        } else {
            ("@DEFAULT_AUDIO_SOURCE@", "source", "@DEFAULT_SOURCE@")
        };
        if let Some(text) = run(&["wpctl", "status"])
            && let Some(mut snap) = wp_status(&text, output)
        {
            // Some versions omit the level from the listing.
            if !snap.available && snap.devices.iter().any(|d| d.default)
                && let Some(level) = run(&["wpctl", "get-volume", wpctl_entity]).and_then(|s| parse_wpctl_volume(&s))
            {
                snap = snapshot_for(snap.devices, Some(level));
            }
            return snap;
        }
        if let Some(text) = run(&["wpctl", "get-volume", wpctl_entity])
            && let Some((volume, muted)) = parse_wpctl_volume(&text)
        {
            return AudioSnapshot { available: true, volume, muted, steps: PERCENT_POSITIONS, ..Default::default() };
        }
        let list = if output { "sinks" } else { "sources" };
        if let Some(text) = run(&["pactl", "-f", "json", "list", list])
            && let Some(default) = run(&["pactl", &format!("get-default-{pactl_kind}")])
            && let Some(snap) = pa_status(&text, &default, output)
        {
            return snap;
        }
        let volume_arg = format!("get-{pactl_kind}-volume");
        let mute_arg = format!("get-{pactl_kind}-mute");
        if let Some(text) = run(&["pactl", volume_arg.as_str(), pactl_entity])
            && let Some(volume) = parse_pactl_volume(&text)
        {
            let muted = run(&["pactl", mute_arg.as_str(), pactl_entity]).is_some_and(|m| parse_pactl_mute(&m));
            return AudioSnapshot { available: true, volume, muted, steps: PERCENT_POSITIONS, ..Default::default() };
        }
        AudioSnapshot::default()
    }

    fn read_output_with(run: &dyn Fn(&[&str]) -> Option<String>) -> AudioSnapshot {
        read_channel_with(true, run)
    }

    fn read_input_with(run: &dyn Fn(&[&str]) -> Option<String>) -> AudioSnapshot {
        read_channel_with(false, run)
    }

    fn set_channel(output: bool, volume: Option<f32>, muted: Option<bool>) {
        let cache = if output { &OUTPUT } else { &INPUT };
        {
            let mut slot = cache.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(s) = slot.as_mut() {
                if let Some(v) = volume {
                    s.volume = clamp01(v);
                }
                if let Some(m) = muted {
                    s.muted = m;
                }
            }
        }
        if let Some(v) = volume {
            enqueue(output, Change::Level(clamp01(v)));
        }
        if let Some(m) = muted {
            enqueue(output, Change::Mute(m));
        }
    }

    #[derive(Debug, PartialEq)]
    enum Change {
        Level(f32),
        Mute(bool),
        Select(Device),
        Preview,
    }

    fn select_args(output: bool, device: &Device, snap: &AudioSnapshot) -> Option<Vec<String>> {
        // A PipeWire id may already have been reused since the picker opened.
        if !snap.devices.contains(device) || !can_switch_to(snap, &device.id) {
            return None;
        }
        let (backend, id) = device.id.split_once(':')?;
        let id = id.parse::<u32>().ok()?.to_string();
        match backend {
            "wp" => Some(vec!["wpctl".into(), "set-default".into(), id]),
            "pa" => Some(vec!["pactl".into(), if output { "set-default-sink" } else { "set-default-source" }.into(), id]),
            _ => None,
        }
    }

    fn apply(output: bool, change: Change) -> bool {
        let (wp, pa) = if output { ("@DEFAULT_AUDIO_SINK@", "@DEFAULT_SINK@") } else { ("@DEFAULT_AUDIO_SOURCE@", "@DEFAULT_SOURCE@") };
        let (verb, fallback, value) = match change {
            Change::Level(v) => ("set-volume", if output { "set-sink-volume" } else { "set-source-volume" }, format!("{:.0}%", v * 100.)),
            Change::Mute(m) => ("set-mute", if output { "set-sink-mute" } else { "set-source-mute" }, u8::from(m).to_string()),
            Change::Preview => return preview(),
            Change::Select(device) => {
                let devices = read_channel_with(output, &super::output_of);
                return select_args(output, &device, &devices)
                    .is_some_and(|args| super::run_silent(&args.iter().map(String::as_str).collect::<Vec<_>>()));
            }
        };
        if !output && input_snapshot().is_none_or(|s| !s.available) { return false }
        super::run_silent(&["wpctl", verb, wp, &value]) || super::run_silent(&["pactl", fallback, pa, &value])
    }

    // A slider can send several changes during one wpctl call. A single worker
    // keeps the final value last, without starting a thread for every pixel.
    fn enqueue(output: bool, change: Change) {
        use crossbeam_channel::{Sender, unbounded};
        static QUEUE: std::sync::OnceLock<Option<Sender<(bool, Change)>>> = std::sync::OnceLock::new();
        let worker = QUEUE.get_or_init(|| {
            let (tx, rx) = unbounded::<(bool, Change)>();
            std::thread::Builder::new().name("rf-audio-set".into()).spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut changes = std::iter::once(first).chain(rx.try_iter()).peekable();
                    while let Some((out, next)) = changes.next() {
                        if matches!(next, Change::Level(_)) && matches!(changes.peek(), Some((side, Change::Level(_))) if *side == out) {
                            continue;
                        }
                        if !apply(out, next) {
                            log::debug!("audio: device unavailable or change declined");
                        }
                    }
                }
            }).ok().map(|_| tx)
        });
        if let Some(tx) = worker {
            let _ = tx.send((output, change));
        }
    }

    pub fn subscribe(callback: impl Fn(&AudioSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::poll(interval, read_once, callback)
    }
    pub fn subscribe_input(callback: impl Fn(&AudioSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::poll(interval, read_input_once, callback)
    }
    pub fn snapshot() -> Option<AudioSnapshot> {
        OUTPUT.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn input_snapshot() -> Option<AudioSnapshot> {
        INPUT.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn read_once() -> AudioSnapshot {
        let snap = read_output_with(&super::output_of);
        *OUTPUT.lock().unwrap_or_else(|p| p.into_inner()) = Some(snap.clone());
        snap
    }
    pub fn read_input_once() -> AudioSnapshot {
        let snap = read_input_with(&super::output_of);
        *INPUT.lock().unwrap_or_else(|p| p.into_inner()) = Some(snap.clone());
        snap
    }
    pub fn set_volume(fraction: f32) {
        set_channel(true, Some(fraction), None);
    }
    pub fn set_muted(muted: bool) {
        set_channel(true, None, Some(muted));
    }
    pub fn set_input_volume(fraction: f32) {
        set_channel(false, Some(fraction), None);
    }
    pub fn set_input_muted(muted: bool) {
        set_channel(false, None, Some(muted));
    }
    // Queue the sound behind the last slider position so it plays at the
    // new level. Playback itself must not delay another volume change (#4875).
    pub fn play_volume_feedback() {
        enqueue(true, Change::Preview);
    }

    fn preview() -> bool {
        use crossbeam_channel::{Sender, bounded};
        // An installed sound helper can still refuse the event. Check
        // its exit status on a separate worker and keep at most one
        // trailing sound if the user is still changing the volume (#4875).
        static PLAYER: std::sync::OnceLock<Option<Sender<()>>> = std::sync::OnceLock::new();
        let worker = PLAYER.get_or_init(|| {
            let (tx, rx) = bounded(1);
            std::thread::Builder::new().name("rf-volume-preview".into()).spawn(move || {
                let sound = "/usr/share/sounds/freedesktop/stereo/audio-volume-change.oga";
                while rx.recv().is_ok() {
                    if !super::run_silent(&["canberra-gtk-play", "--id=audio-volume-change"])
                        && std::path::Path::new(sound).is_file() && !super::run_silent(&["pw-play", sound])
                    {
                        super::run_silent(&["paplay", sound]);
                    }
                }
            }).ok().map(|_| tx)
        });
        worker.as_ref().is_some_and(|tx| !matches!(tx.try_send(()), Err(crossbeam_channel::TrySendError::Disconnected(_))))
    }

    fn select(output: bool, id: &str) {
        let snap = if output { snapshot() } else { input_snapshot() };
        if let Some(snap) = snap && can_switch_to(&snap, id)
            && let Some(device) = snap.devices.into_iter().find(|d| d.id == id)
        {
            enqueue(output, Change::Select(device));
        }
    }

    pub fn set_default_output(id: &str) { select(true, id) }
    pub fn set_default_input(id: &str) { select(false, id) }
    pub fn can_switch_to(s: &AudioSnapshot, id: &str) -> bool {
        !id.is_empty() && s.devices.iter().any(|d| d.id == id && !d.default)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn fake<'a>(outputs: &'a [(&'a str, &'a str)]) -> impl Fn(&[&str]) -> Option<String> + 'a {
            move |args| {
                let key = args.join(" ");
                outputs.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_string())
            }
        }

        #[test]
        fn wireplumber_lists_only_nodes_of_the_requested_kind() {
            let status = "PipeWire\nAudio\n ├─ Sinks:\n │ * 32. USB Speakers [vol: 0.36 MUTED]\n │ 33. Desk [vol: 1.00]\n ├─ Sources:\n │ 34. Mic [vol: 0.40]\n ├─ Streams:\n 35. Player\nVideo\n ├─ Sources:\n │ * 77. Camera\n";
            let s = wp_status(status, true).unwrap();
            assert_eq!((s.device.as_str(), s.muted, s.volume), ("USB Speakers", true, 0.36));
            assert_eq!(s.devices.len(), 2);
            assert!(!can_switch_to(&s, "wp:32"));
            assert_eq!(select_args(true, &s.devices[1], &s).unwrap(), ["wpctl", "set-default", "33"]);
            let stale = Device { name: "Removed".into(), ..s.devices[1].clone() };
            assert!(select_args(true, &stale, &s).is_none());
            let input = read_input_with(&fake(&[("wpctl status", status), ("wpctl get-volume @DEFAULT_AUDIO_SOURCE@", "Volume: 0.36")]));
            assert!(!input.available, "no default microphone, even if the monitor has a level");
            assert_eq!(input.devices.len(), 1);
            assert_eq!(input.devices[0].name, "Mic");
        }

        #[test]
        fn pulse_lists_real_microphones_and_uses_their_numeric_indices() {
            let text = r#"[{"name":"a.monitor","index":1},{"name":"mic.usb","index":7,"description":"USB","mute":false,"volume":{"mono":{"value_percent":"75%"}}},{"name":"other","index":9}]"#;
            let snap = pa_status(text, "mic.usb\n", false).unwrap();
            assert_eq!(snap.device, "USB");
            assert_eq!(snap.volume, 0.75);
            assert_eq!(snap.devices.len(), 2);
            assert_eq!(select_args(false, &snap.devices[1], &snap).unwrap(), ["pactl", "set-default-source", "9"]);
            assert!(!can_switch_to(&snap, "pa:1"));
        }

        #[test]
        fn the_wheel_reaches_every_percent_and_moves_on_coarse_devices() {
            for n in 0..=100 {
                let v = n as f32 / 100.;
                assert_eq!(slider_to_volume(v, PERCENT_POSITIONS), v);
                assert_eq!(step_towards(v, v + 0.01, PERCENT_POSITIONS), (n + 1).min(100) as f32 / 100.);
                assert_eq!(step_towards(v, v - 0.01, PERCENT_POSITIONS), (n - 1).max(0) as f32 / 100.);
            }
            assert_eq!(step_towards(0.5, 0.49, 5), 0.25);
            assert_eq!(step_towards(0.5, 0.51, 5), 0.75);
            assert_eq!(step_towards(0.5, 0.5, 5), 0.5);
            assert_eq!(step_towards(1.0, 1.02, 5), 1.0);
        }

        #[test]
        fn wpctl_and_pactl_volume_lines_are_read() {
            assert_eq!(parse_wpctl_volume("Volume: 0.42\n"), Some((0.42, false)));
            assert_eq!(parse_wpctl_volume("Volume: 0.42 [MUTED]\n"), Some((0.42, true)));
            assert_eq!(parse_wpctl_volume("Volume: 1.50\n"), Some((1.0, false)));
            assert_eq!(parse_wpctl_volume("not a volume"), None);
            assert_eq!(
                parse_pactl_volume("Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB\n"),
                Some(0.5)
            );
            assert!(parse_pactl_mute("Mute: yes\n"));
            assert!(!parse_pactl_mute("Mute: no\n"));
        }

        #[test]
        fn output_and_input_volume_come_from_whichever_backend_answers() {
            let wp = [("wpctl get-volume @DEFAULT_AUDIO_SINK@", "Volume: 0.42 [MUTED]\n")];
            let got = read_output_with(&fake(&wp));
            assert!(got.available);
            assert_eq!((got.volume, got.muted, got.steps), (0.42, true, 101));

            let pa = [
                ("pactl get-sink-volume @DEFAULT_SINK@", "Volume: mono: 16384 /  25% / -36.12 dB\n"),
                ("pactl get-sink-mute @DEFAULT_SINK@", "Mute: yes\n"),
            ];
            let got = read_output_with(&fake(&pa));
            assert!(got.available);
            assert!((got.volume - 0.25).abs() < 1e-6);
            assert!(got.muted);

            let mic = [("wpctl get-volume @DEFAULT_AUDIO_SOURCE@", "Volume: 0.75\n")];
            let got = read_input_with(&fake(&mic));
            assert!(got.available);
            assert_eq!((got.volume, got.muted, got.steps), (0.75, false, 101));

            assert_eq!(read_output_with(&fake(&[])), AudioSnapshot::default());
            assert_eq!(read_input_with(&fake(&[])), AudioSnapshot::default());
        }
    }
}

pub mod bluetooth {
    use super::Subscription;

    pub use super::radio::Power;

    /// One paired device.
    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct Device {
        pub name: String,
        pub connected: bool,
        pub address: Option<String>,
        pub battery: Option<u8>,
        pub audio: bool,
        pub music: bool,
        pub voice: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct BluetoothSnapshot {
        pub available: bool,
        pub power: Power,
        pub connected: Vec<String>,
        pub devices: Vec<Device>,
        pub version: Option<&'static str>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Pace {
        Panel,
        Background,
    }

    pub fn subscribe(callback: impl Fn(&BluetoothSnapshot) + Send + Sync + 'static) -> Subscription {
        subscribe_paced(Pace::Panel, callback)
    }
    pub fn subscribe_paced(pace: Pace, callback: impl Fn(&BluetoothSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::poll(move |s: &BluetoothSnapshot| {
            std::time::Duration::from_secs(if !s.available { 15 } else if pace == Pace::Panel { 2 } else { 8 })
        }, read_once, callback)
    }
    pub fn read_once() -> BluetoothSnapshot {
        super::bluez::read()
    }
    pub fn devices_of(paired: Vec<String>, connected: &[String]) -> Vec<Device> {
        let mut out: Vec<Device> = connected.iter().map(|n| Device { name: n.clone(), connected: true, ..Default::default() }).collect();
        let mut rest: Vec<String> = paired.into_iter().filter(|n| !connected.contains(n)).collect();
        rest.sort_by_key(|n| n.to_lowercase());
        rest.dedup();
        out.extend(rest.into_iter().map(|name| Device { name, ..Default::default() }));
        out
    }
}

pub mod btaudio {
    /// A paired Bluetooth sound device.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Sound {
        pub address: String,
        pub name: String,
        pub connected: bool,
    }

    pub fn sounds() -> Vec<Sound> {
        super::bluez::read().devices.into_iter().filter(|d| d.audio)
            .filter_map(|d| Some(Sound { address: d.address?, name: d.name, connected: d.connected })).collect()
    }
    pub fn battery_levels() -> Vec<(String, u8)> {
        super::bluez::read().devices.into_iter().filter(|d| d.connected)
            .filter_map(|d| Some((d.address?, d.battery?))).collect()
    }
    pub fn adapter_present() -> bool {
        super::bluez::power().is_some()
    }
    pub fn set_connected(address: &str, connect: bool) -> Result<usize, String> {
        super::bluez::connect(address, connect)
    }
    pub fn sound_links(ends: &[Sound]) -> Vec<(String, bool, bool)> {
        // Device1.Connected alone does not identify the active profile.
        audio_of(ends).into_iter().map(|a| (a, false, false)).collect()
    }
    pub fn audio_of(ends: &[Sound]) -> Vec<String> {
        let mut addresses: Vec<_> = ends.iter().map(|d| d.address.clone()).collect();
        addresses.sort_unstable();
        addresses.dedup();
        addresses
    }
}

pub mod brightness;

pub mod hyperwatch {
    use super::Subscription;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Signal {
        UserKey,
        PanelBrightness(u32),
        LockKey(u16),
    }

    pub fn is_user_key(vk: u16) -> bool {
        (0xAD..=0xB3).contains(&vk)
    }

    pub fn is_lock_key(vk: u16) -> bool {
        matches!(vk, 0x14 | 0x90 | 0x91)
    }

    /// Whether a lock key is on. False on Linux in stage 1.
    pub fn lock_on(_vk: u16) -> bool {
        false
    }

    pub fn wants_raw_input(hooks: usize) -> bool {
        matches!(hooks, 0)
    }

    pub fn start(_callback: impl Fn(Signal) + Send + 'static) -> Subscription {
        Subscription::none()
    }
}

pub mod inuse;

pub mod media {
    use std::sync::Arc;
    use std::time::Instant;


    /// The side of the square the artwork is cut down to, in px.
    pub const ART_PX: u32 = 128;

    /// A decoded picture: BGRA bytes, straight alpha, `size` x `size`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Artwork {
        pub size: u32,
        pub bgra: Vec<u8>,
        /// Which picture this is (a new one has a new number).
        pub id: u64,
    }

    #[derive(Clone, Debug)]
    pub struct MediaSession {
        pub app: String,
        pub title: String,
        pub artist: String,
        pub playing: bool,
        pub can_previous: bool,
        pub can_next: bool,
        pub can_toggle: bool,
        pub can_seek: bool,
        pub artwork: Option<Arc<Artwork>>,
    }

    impl PartialEq for MediaSession {
        fn eq(&self, o: &Self) -> bool {
            self.app == o.app
                && self.title == o.title
                && self.artist == o.artist
                && self.playing == o.playing
                && self.can_previous == o.can_previous
                && self.can_next == o.can_next
                && self.can_toggle == o.can_toggle
                && self.can_seek == o.can_seek
                && self.artwork.as_ref().map(|a| a.id) == o.artwork.as_ref().map(|a| a.id)
        }
    }

    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct MediaSnapshot {
        pub available: bool,
        pub session: Option<MediaSession>,
        pub timeline: Option<Timeline>,
        pub sources: usize,
        pub source: usize,
        pub aumid: String,
    }

    /// Where a track is: how long it is, and where it stood at `at`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Timeline {
        pub duration_ms: u64,
        pub position_ms: u64,
        pub at: Instant,
    }

    impl Timeline {
        pub fn position_at(&self, now: Instant, playing: bool) -> u64 {
            let moved = if playing { now.saturating_duration_since(self.at).as_millis() as u64 } else { 0 };
            (self.position_ms + moved).min(self.duration_ms)
        }
        pub fn fraction_at(&self, now: Instant, playing: bool) -> f32 {
            if self.duration_ms == 0 { 0.0 } else { self.position_at(now, playing) as f32 / self.duration_ms as f32 }
        }
    }

    pub fn timeline_of(start: i64, end: i64, position: i64, age: i64, now: Instant) -> Option<Timeline> {
        let length = end.checked_sub(start).filter(|l| *l > 0)?;
        let at = now.checked_sub(std::time::Duration::from_nanos(age.max(0) as u64 * 100)).unwrap_or(now);
        Some(Timeline { duration_ms: (length / 10_000) as u64, position_ms: ((position - start).clamp(0, length) / 10_000) as u64, at })
    }

    pub fn position_ticks(start: i64, ms: u64) -> i64 {
        start.saturating_add((ms as i64).saturating_mul(10_000))
    }

    /// A time as a player writes it: "0:07", "3:25", "1:02:45".
    pub fn clock(ms: u64) -> String {
        let s = ms / 1000;
        if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Transport {
        Previous,
        PlayPause,
        Next,
    }

    pub type ArtKey = (String, String, String);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ArtNext {
        Done,
        RetryLater,
    }

    #[derive(Debug, Default)]
    pub struct ArtState {
        key: Option<ArtKey>,
        art: Option<Arc<Artwork>>,
        misses: u8,
    }

    impl ArtState {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn picture(&self) -> Option<Arc<Artwork>> {
            self.art.clone()
        }
        pub fn needs_decode(&self, key: &ArtKey) -> bool {
            self.key.as_ref() != Some(key) || (self.art.is_none() && self.misses < 3)
        }
        pub fn clear(&mut self) {
            *self = Self::default();
        }
        pub fn offer(&mut self, key: ArtKey, decoded: Option<(Vec<u8>, u32)>) -> ArtNext {
            // A player can announce a new cover before it finishes writing
            // the file. Retry on the next polls without showing the old one.
            if self.key.as_ref() != Some(&key) {
                self.clear();
                self.key = Some(key);
            }
            match decoded {
                Some((bgra, size)) => {
                    // The panel keeps its last picture between subscriptions.
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
                    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                    self.art = Some(Arc::new(Artwork { size, bgra, id }));
                    self.misses = 0;
                    ArtNext::Done
                }
                None => {
                    self.misses = self.misses.saturating_add(1);
                    if self.misses >= 3 { ArtNext::Done } else { ArtNext::RetryLater }
                }
            }
        }
    }

    mod artwork;
    pub use artwork::decode_artwork;
    mod mpris;
    pub use mpris::{Media, open_player, preview_media, read_once, subscribe};

    pub fn is_program_of(aumid: &str, exe: &std::path::Path) -> bool {
        let want = aumid.to_lowercase();
        let full = exe.to_string_lossy().to_lowercase();
        let file = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        !want.is_empty() && (want == full || want == file || Some(want.as_str()) == file.strip_suffix(".exe"))
    }

    pub fn next_source(count: usize, shown: Option<usize>) -> Option<usize> {
        (count > 0).then(|| shown.map_or(0, |i| (i + 1) % count))
    }

    pub fn app_name(aumid: &str) -> String {
        aumid.rsplit(['\\', '/']).next().unwrap_or(aumid).to_string()
    }


    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PreviewMedia {
        pub source: String,
        pub playing: bool,
        pub actions: Vec<Transport>,
    }
}

pub mod network {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::Subscription;

    static SNAPSHOT: Mutex<Option<NetworkSnapshot>> = Mutex::new(None);
    static REFRESH: AtomicUsize = AtomicUsize::new(0);
    const POLL: Duration = Duration::from_secs(2);

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct DefaultRoute {
        iface: String,
        gateway: Option<String>,
        ipv6: bool,
    }

    /// What the machine is connected through.
    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub enum Link {
        #[default]
        Disconnected,
        Ethernet,
        WiFi { name: String, bars: u8 },
        Cellular,
        Other,
    }

    /// How far the connection reaches.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Reach {
        #[default]
        None,
        Local,
        SignIn,
        Internet,
    }

    pub const SIGN_IN_PAGE: &str = "http://www.msftconnecttest.com/redirect";

    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct NetworkSnapshot {
        pub available: bool,
        pub link: Link,
        pub reach: Reach,
        pub address: Option<String>,
        pub gateway: Option<String>,
        pub dns: Vec<String>,
        pub speed_mbps: Option<u64>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DnsOwner {
        Router,
        Known(&'static str),
        Local,
        Other,
    }

    pub fn known_resolver(ip: &std::net::IpAddr) -> Option<&'static str> {
        use std::net::IpAddr;
        match ip {
            IpAddr::V4(v4) => match v4.octets() {
                [1, 1, 1, 1..=3] | [1, 0, 0, 1..=3] => Some("Cloudflare"),
                [8, 8, 8, 8] | [8, 8, 4, 4] => Some("Google"),
                [9, 9, 9, 9..=11] | [149, 112, 112, 9..=11] | [149, 112, 112, 112] => Some("Quad9"),
                [208, 67, 222, 222 | 123] | [208, 67, 220, 220 | 123] => Some("OpenDNS"),
                [94, 140, 14, 14 | 15 | 140 | 141] | [94, 140, 15, 15 | 16] => Some("AdGuard"),
                [77, 88, 8, 1 | 8 | 2 | 88 | 3 | 7] => Some("Yandex"),
                [45, 90, 28 | 30, _] => Some("NextDNS"),
                [76, 76, 2 | 10, _] => Some("Control D"),
                [185, 228, 168, 168 | 10 | 9] | [185, 228, 169, 168 | 11 | 9] => Some("CleanBrowsing"),
                [185, 222, 222, 222] | [45, 11, 45, 11] => Some("DNS.SB"),
                [86, 54, 11, 1 | 201 | 12 | 212 | 13 | 213 | 11 | 211 | 100 | 200] => Some("DNS4EU"),
                [101, 101, 101, 101] | [101, 102, 103, 104] => Some("Quad101"),
                [223, 5, 5, 5] | [223, 6, 6, 6] => Some("AliDNS"),
                [119, 29, 29, 29] => Some("DNSPod"),
                [8, 26, 56, 26] | [8, 20, 247, 20] => Some("Comodo"),
                [149, 112, 121 | 122, 10 | 20 | 30] => Some("CIRA Canadian Shield"),
                [195, 175, 39, 39 | 40 | 49 | 50] => Some("Türk Telekom"),
                _ => None,
            },
            IpAddr::V6(v6) => match v6.segments() {
                [0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111 | 0x1001 | 0x1112 | 0x1002 | 0x1113 | 0x1003] => Some("Cloudflare"),
                [0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888 | 0x8844] => Some("Google"),
                [0x2620, 0xfe, 0, 0, 0, 0, 0, 0xfe | 0x9 | 0x10 | 0x11] | [0x2620, 0xfe, 0, 0, 0, 0, 0xfe, 0x10 | 0x11] => Some("Quad9"),
                [0x2620, 0x119, 0x35 | 0x53, 0, 0, 0, 0, 0x35 | 0x53] => Some("OpenDNS"),
                [0x2a10, 0x50c0, 0, 0, 0, 0, 0xad1 | 0xad2 | 0x1 | 0x2 | 0xbad1 | 0xbad2, 0xff] => Some("AdGuard"),
                [0x2a02, 0x6b8, 0, 0 | 1, 0, 0, 0xfeed, 0xff | 0xbad | 0xa11] => Some("Yandex"),
                [0x2606, 0x1a40, 0 | 1, 0, 0, 0, 0, 0..=5] => Some("Control D"),
                [0x2a0d, 0x2a00, 1 | 2, 0, 0, 0, 0, 0..=2] => Some("CleanBrowsing"),
                [0x2a09 | 0x2a11, 0, 0, 0, 0, 0, 0, 0] => Some("DNS.SB"),
                [0x2a13, 0x1001, 0, 0, 0x86, 0x54, 0x11, 0x1 | 0x201 | 0x12 | 0x212 | 0x13 | 0x213 | 0x11 | 0x211 | 0x100 | 0x200] => Some("DNS4EU"),
                [0x2001, 0xde4, 0, 0, 0, 0, 0, 0x101 | 0x102] => Some("Quad101"),
                [0x2400, 0x3200, 0 | 0xbaba, 0, 0, 0, 0, 1] => Some("AliDNS"),
                [0x2620, 0x10a, 0x80bb | 0x80bc, 0, 0, 0, 0, 0x10 | 0x20 | 0x30] => Some("CIRA Canadian Shield"),
                _ => None,
            },
        }
    }

    pub fn dns_owner(server: &str, gateway: Option<&str>) -> DnsOwner {
        use std::net::IpAddr;
        let Ok(ip) = server.trim().parse::<IpAddr>() else { return DnsOwner::Other };
        if gateway.and_then(|g| g.trim().parse::<IpAddr>().ok()) == Some(ip) {
            return DnsOwner::Router;
        }
        if let Some(name) = known_resolver(&ip) {
            return DnsOwner::Known(name);
        }
        match ip {
            IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => DnsOwner::Router,
            IpAddr::V6(v6) if (v6.segments()[0] & 0xfe00) == 0xfc00 => DnsOwner::Local,
            IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => DnsOwner::Local,
            _ => DnsOwner::Other,
        }
    }

    pub fn router_page(gateway: &str) -> Option<String> {
        gateway.trim().parse::<std::net::Ipv4Addr>().ok().map(|ip| format!("http://{ip}"))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum NetworkGlyph {
        Off,
        Ethernet,
        WiFi(u8),
        Other,
        NoInternet,
    }

    pub fn glyph(s: &NetworkSnapshot) -> NetworkGlyph {
        if !s.available {
            return NetworkGlyph::Off;
        }
        match &s.link {
            Link::Disconnected => NetworkGlyph::Off,
            _ if matches!(s.reach, Reach::Local | Reach::SignIn) => NetworkGlyph::NoInternet,
            Link::Ethernet => NetworkGlyph::Ethernet,
            Link::WiFi { bars, .. } => NetworkGlyph::WiFi(wifi_steps(*bars)),
            Link::Cellular | Link::Other => NetworkGlyph::Other,
        }
    }

    pub fn wifi_steps(bars: u8) -> u8 {
        match bars {
            0 => 0,
            1 | 2 => 1,
            3 | 4 => 2,
            _ => 3,
        }
    }

    pub fn link_of_iana(iana: u32) -> &'static str {
        match iana {
            6 => "ethernet",
            71 => "wifi",
            243 | 244 => "cellular",
            _ => "other",
        }
    }

    pub fn physical_at(links: &[(Link, bool)]) -> Option<usize> {
        let real = |l: &Link| matches!(l, Link::Ethernet | Link::WiFi { .. });
        links.iter().position(|(l, internet)| *internet && real(l)).or_else(|| links.iter().position(|(l, _)| real(l)))
    }

    fn usable(flags: &str, iface: &str) -> bool {
        // RTF_UP without RTF_REJECT. Linux also lists a catch-all unreachable IPv6 route on lo.
        iface != "lo" && u32::from_str_radix(flags, 16).is_ok_and(|bits| bits & 0x201 == 1)
    }

    fn parse_default_route(text: &str) -> Option<DefaultRoute> {
        text.lines().skip(1).filter_map(|line| {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() < 8 || f[1] != "00000000" || f[7] != "00000000" || !usable(f[3], f[0]) {
                return None;
            }
            let gateway = u32::from_str_radix(f[2], 16).ok()?;
            let gateway = (gateway != 0).then(|| Ipv4Addr::from(gateway.to_ne_bytes()).to_string());
            Some((f[6].parse::<u32>().ok()?, DefaultRoute { iface: f[0].into(), gateway, ipv6: false }))
        }).min_by_key(|(metric, _)| *metric).map(|(_, route)| route)
    }

    fn parse_ipv6_route(text: &str) -> Option<DefaultRoute> {
        text.lines().filter_map(|line| {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.len() < 10 || f[0] != "00000000000000000000000000000000" || f[1] != "00" || f[3] != "00" || !usable(f[8], f[9]) {
                return None;
            }
            let gateway = u128::from_str_radix(f[4], 16).ok()?;
            let gateway = (gateway != 0).then(|| Ipv6Addr::from(gateway).to_string());
            Some((u32::from_str_radix(f[5], 16).ok()?, DefaultRoute { iface: f[9].into(), gateway, ipv6: true }))
        }).min_by_key(|(metric, _)| *metric).map(|(_, route)| route)
    }

    fn parse_resolv(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if words.next() != Some("nameserver") {
                continue;
            }
            let Some(server) = words.next() else { continue };
            if server.parse::<std::net::IpAddr>().is_ok() && !out.iter().any(|s| s == server) {
                out.push(server.to_string());
            }
        }
        out
    }

    fn parse_wireless_bars(text: &str, iface: &str) -> Option<u8> {
        let prefix = format!("{iface}:");
        for line in text.lines() {
            let Some(rest) = line.trim_start().strip_prefix(&prefix) else { continue };
            let quality: f32 = rest.split_whitespace().nth(1)?.trim_end_matches('.').parse().ok()?;
            if !quality.is_finite() {
                return None;
            }
            return Some((quality.clamp(0.0, 70.0) / 70.0 * 5.0).round() as u8);
        }
        None
    }

    fn parse_iw_link(text: &str) -> Option<String> {
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("SSID:") {
                let name = rest.trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
        None
    }

    fn parse_nmcli_connection(text: &str) -> Option<String> {
        let line = text.lines().next()?.trim();
        let name = line.strip_prefix("GENERAL.CONNECTION:")?.trim();
        (!name.is_empty()).then(|| name.replace("\\:", ":"))
    }

    fn query_wifi_name(iface: &str) -> Option<String> {
        if let Some(text) = super::output_of(&["iw", "dev", iface, "link"])
            && let Some(name) = parse_iw_link(&text)
        {
            return Some(name);
        }
        super::output_of(&["nmcli", "-t", "-f", "GENERAL.CONNECTION", "dev", "show", iface]).and_then(|text| parse_nmcli_connection(&text))
    }

    #[derive(Clone, Default)]
    struct Details {
        name: Option<String>,
        address: Option<String>,
        reach: Option<Reach>,
    }

    fn interface_address(text: &str, ipv6: bool) -> Option<String> {
        let data: serde_json::Value = serde_json::from_str(text).ok()?;
        data.as_array()?.iter().filter_map(|iface| iface.get("addr_info")?.as_array()).flatten()
            .filter(|a| a["scope"] == "global" && a["tentative"] != true && a["dadfailed"] != true)
            .filter_map(|a| a["local"].as_str()?.parse::<IpAddr>().ok())
            .find(|ip| ip.is_ipv6() == ipv6 && !ip.is_unspecified() && !ip.is_loopback())
            .map(|ip| ip.to_string())
    }

    fn connectivity(state: &str) -> Option<Reach> {
        match state.trim() {
            "full" => Some(Reach::Internet),
            "limited" | "none" => Some(Reach::Local),
            "portal" => Some(Reach::SignIn),
            _ => None,
        }
    }

    fn query_details(route: &DefaultRoute, wireless: bool) -> Details {
        let name = if wireless { query_wifi_name(&route.iface) } else { None };
        let address = super::output_of(&["ip", "-j", "address", "show", "dev", &route.iface, "scope", "global"])
            .and_then(|s| interface_address(&s, route.ipv6));
        // Read NetworkManager's existing verdict. Never start a connectivity check from the dock.
        let reach = super::output_of(&["nmcli", "-t", "-f", "CONNECTIVITY", "general"]).and_then(|s| connectivity(&s));
        Details { name, address, reach }
    }

    fn read_from(proc_root: &Path, sys_root: &Path, resolv: &Path, query: &mut dyn FnMut(&DefaultRoute, bool) -> Details) -> NetworkSnapshot {
        let v4 = std::fs::read_to_string(proc_root.join("net/route")).ok();
        let route = v4.as_deref().and_then(parse_default_route).or_else(|| {
            std::fs::read_to_string(proc_root.join("net/ipv6_route")).ok().and_then(|s| parse_ipv6_route(&s))
        });
        let Some(route) = route else {
            let available = v4.is_some() || proc_root.join("net/ipv6_route").is_file();
            return NetworkSnapshot { available, ..Default::default() };
        };
        let dns = std::fs::read_to_string(resolv).map(|t| parse_resolv(&t)).unwrap_or_default();
        let net_dir = sys_root.join("class/net").join(&route.iface);
        let speed_mbps = std::fs::read_to_string(net_dir.join("speed")).ok().and_then(|t| t.trim().parse::<u64>().ok()).filter(|s| *s > 0);
        let wireless = net_dir.join("wireless").exists() || route.iface.starts_with("wl") || route.iface.starts_with("wlan");
        let details = query(&route, wireless);
        let link = if wireless {
            let bars = std::fs::read_to_string(proc_root.join("net/wireless"))
                .ok()
                .and_then(|t| parse_wireless_bars(&t, &route.iface))
                .unwrap_or(3);
            let name = details.name.unwrap_or_default();
            Link::WiFi { name, bars }
        } else {
            Link::Ethernet
        };
        NetworkSnapshot { available: true, link, reach: details.reach.unwrap_or(Reach::Internet), address: details.address, gateway: route.gateway, dns, speed_mbps }
    }

    pub fn subscribe(callback: impl Fn(&NetworkSnapshot) + Send + Sync + 'static) -> Subscription {
        // Track routing and signal changes every two seconds, without starting several processes every time.
        let mut cached: Option<(DefaultRoute, usize, Instant, Details)> = None;
        Subscription::poll(|_| POLL, move || {
            let generation = REFRESH.load(Ordering::Relaxed);
            let snap = read_with(&mut |route, wireless| {
                if let Some((key, seen, at, details)) = &cached
                    && key == route && *seen == generation && at.elapsed() < Duration::from_secs(15)
                {
                    return details.clone();
                }
                let details = query_details(route, wireless);
                cached = Some((route.clone(), generation, Instant::now(), details.clone()));
                details
            });
            if snap.link == Link::Disconnected {
                cached = None;
            }
            snap
        }, callback)
    }
    pub fn snapshot() -> Option<NetworkSnapshot> {
        SNAPSHOT.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn refresh() {
        REFRESH.fetch_add(1, Ordering::Relaxed);
    }
    pub fn read_once() -> NetworkSnapshot {
        read_with(&mut query_details)
    }
    fn read_with(query: &mut dyn FnMut(&DefaultRoute, bool) -> Details) -> NetworkSnapshot {
        let snap = read_from(Path::new("/proc"), Path::new("/sys"), Path::new("/etc/resolv.conf"), query);
        *SNAPSHOT.lock().unwrap_or_else(|p| p.into_inner()) = Some(snap.clone());
        snap
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::{Path, PathBuf};

        fn scratch(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("rf-sysstatus-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn write(path: &Path, text: &str) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, text).unwrap();
        }

        fn route_with(iface: &str, gateway: &str, flags: &str) -> String {
            format!(
                "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n{iface}\t00000000\t{gateway}\t{flags}\t0\t0\t600\t00000000\t0\t0\t0\n"
            )
        }

        #[test]
        fn default_routes_resolvers_and_wifi_text_are_parsed() {
            let r = parse_default_route(&route_with("eth0", "0101A8C0", "0003")).unwrap();
            assert_eq!(r.iface, "eth0");
            assert_eq!(r.gateway.as_deref(), Some("192.168.1.1"));
            assert!(parse_default_route(&route_with("eth0", "0101A8C0", "0002")).is_none());
            assert!(parse_default_route(&route_with("eth0", "0101A8C0", "0003").replace("\t600\t00000000\t", "\t600\t00FFFFFF\t")).is_none());
            assert_eq!(
                parse_resolv("# comment\nnameserver 1.1.1.1\nsearch lan\nnameserver 1.1.1.1\nnameserver bogus\nnameserver 2606:4700:4700::1111\n"),
                vec!["1.1.1.1", "2606:4700:4700::1111"]
            );
            let wireless = "Inter-| sta-| Quality\n face | tus | link level noise\n wlan0: 0000   42.  -55.  -256        0      0      0      0      0        0\n";
            assert_eq!(parse_wireless_bars(wireless, "wlan0"), Some(3));
            let full = " wlan0: 0000   70.  -30.  -256        0      0      0      0      0        0\n";
            assert_eq!(parse_wireless_bars(full, "wlan0"), Some(5));
            assert_eq!(parse_wireless_bars(wireless, "eth0"), None);
            assert_eq!(parse_iw_link("\tSSID: Home Wi-Fi\n\tfreq: 5180\n"), Some("Home Wi-Fi".into()));
            assert_eq!(parse_nmcli_connection("GENERAL.CONNECTION:Home Wi-Fi\n"), Some("Home Wi-Fi".into()));
            assert_eq!(parse_nmcli_connection("GENERAL.CONNECTION:\n"), None);
        }

        #[test]
        fn the_active_default_route_has_the_lowest_usable_metric() {
            let route = |name, flags, metric: u32| route_with(name, "00000000", flags).replace("\t600\t", &format!("\t{metric}\t"));
            let routes = route("wlan0", "0001", 600) + &route("tun0", "0201", 10) + &route("eth0", "0001", 50);
            assert_eq!(parse_default_route(&routes).unwrap().iface, "eth0");
            assert!(parse_default_route(&route("lo", "0001", 0)).is_none());
        }

        #[test]
        fn an_ipv6_only_route_can_reach_a_sign_in_page() {
            let root = scratch("network-v6");
            let z = "00000000000000000000000000000000";
            let reject = format!("{z} 00 {z} 00 {z} ffffffff 0 0 00200200 lo\n");
            assert!(parse_ipv6_route(&reject).is_none());
            let route = format!("{z} 00 {z} 00 fe800000000000000000000000000001 00000400 0 0 00000003 eth0\n");
            write(&root.join("net/ipv6_route"), &(reject + &route));
            let ips = r#"[{"addr_info":[{},{"scope":"global","local":"192.0.2.9"},
                {"scope":"link","local":"fe80::2"},{"scope":"global","local":"2001:db8::3","tentative":true},
                {"scope":"global","local":"2001:db8::4"}]}]"#;
            let snap = read_from(&root, &root, &root.join("resolv.conf"), &mut |r, wireless| {
                assert!(!wireless);
                Details { address: interface_address(ips, r.ipv6), reach: connectivity("portal\n"), ..Default::default() }
            });
            assert!(snap.available);
            assert_eq!(snap.address.as_deref(), Some("2001:db8::4"));
            assert_eq!(snap.gateway.as_deref(), Some("fe80::1"));
            assert_eq!(snap.reach, Reach::SignIn);
            assert_eq!(glyph(&snap), NetworkGlyph::NoInternet);
            assert_eq!(interface_address(ips, false).as_deref(), Some("192.0.2.9"));
            assert_eq!(interface_address("not JSON", false), None);
            assert_eq!(connectivity("limited"), Some(Reach::Local));
            assert_eq!(connectivity("full"), Some(Reach::Internet));
            assert_eq!(connectivity("unknown"), None);
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn an_ethernet_route_reads_its_gateway_dns_and_speed() {
            let root = scratch("network-ethernet");
            let proc = root.join("proc");
            let sys = root.join("sys");
            let resolv = root.join("resolv.conf");
            write(&proc.join("net/route"), &route_with("eth0", "0101A8C0", "0003"));
            write(&sys.join("class/net/eth0/speed"), "1000\n");
            write(&resolv, "nameserver 1.1.1.1\nnameserver 9.9.9.9\n");
            let got = read_from(&proc, &sys, &resolv, &mut |_, _| Details::default());
            assert!(got.available);
            assert_eq!(got.link, Link::Ethernet);
            assert_eq!(got.reach, Reach::Internet);
            assert_eq!(got.gateway.as_deref(), Some("192.168.1.1"));
            assert_eq!(got.dns, ["1.1.1.1", "9.9.9.9"]);
            assert_eq!(got.speed_mbps, Some(1000));
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn a_wireless_route_uses_its_name_and_bars_and_bad_roots_are_not_invented() {
            let root = scratch("network-wifi");
            let proc = root.join("proc");
            let sys = root.join("sys");
            let resolv = root.join("resolv.conf");
            write(&proc.join("net/route"), &route_with("wlan0", "0101A8C0", "0003"));
            write(&proc.join("net/wireless"), " face | tus | link level noise\n wlan0: 0000   70.  -30.  -256        0      0\n");
            std::fs::create_dir_all(sys.join("class/net/wlan0/wireless")).unwrap();
            let got = read_from(&proc, &sys, &resolv, &mut |_, _| Details { name: Some("Home Wi-Fi".into()), ..Default::default() });
            assert_eq!(got.link, Link::WiFi { name: "Home Wi-Fi".into(), bars: 5 });
            let got = read_from(&proc, &sys, &resolv, &mut |_, _| Details::default());
            assert_eq!(got.link, Link::WiFi { name: String::new(), bars: 5 });
            std::fs::remove_file(proc.join("net/route")).unwrap();
            let missing = read_from(&proc, &sys, &resolv, &mut |_, _| Details::default());
            assert!(!missing.available);
            assert_eq!(missing.link, Link::Disconnected);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

pub mod power {
    use std::path::Path;
    use std::time::Duration;

    use super::Subscription;

    /// What the interface draws the battery from.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct BatterySnapshot {
        pub present: bool,
        pub percent: Option<u8>,
        pub charging: bool,
        pub on_ac: bool,
        pub saver: bool,
        pub minutes_left: Option<u32>,
    }

    /// The pure part: a `SYSTEM_POWER_STATUS` as its fields.
    pub fn from_status(ac_line: u8, battery_flag: u8, percent: u8, system_flag: u8, seconds_left: u32) -> BatterySnapshot {
        let present = battery_flag != 255 && battery_flag & 128 == 0;
        if !present {
            return BatterySnapshot::default();
        }
        BatterySnapshot {
            present: true,
            percent: (percent <= 100).then_some(percent),
            charging: battery_flag & 8 != 0,
            on_ac: ac_line == 1,
            saver: system_flag & 1 != 0,
            minutes_left: (seconds_left != u32::MAX).then_some(seconds_left / 60),
        }
    }

    fn read_num(path: &Path) -> Option<u64> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    fn read_word(path: &Path) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let word = text.trim();
        (!word.is_empty()).then(|| word.to_string())
    }

    fn percent_of(now: u64, full: u64) -> Option<u8> {
        (full > 0).then(|| ((now.min(full) as f64 / full as f64 * 100.0).round() as u8).min(100))
    }

    /// Reads `/sys/class/power_supply` under `root`. No battery: an empty snapshot; bad files are skipped, not panics.
    pub fn read_battery_in(root: &Path) -> BatterySnapshot {
        let Ok(entries) = std::fs::read_dir(root) else { return BatterySnapshot::default() };
        let mut battery: Option<BatterySnapshot> = None;
        let mut on_ac = false;
        for entry in entries.flatten() {
            let dir = entry.path();
            let kind = read_word(&dir.join("type")).unwrap_or_default();
            // A keyboard or headset can expose its own battery alongside the laptop's (#4875).
            if read_word(&dir.join("scope")).as_deref() == Some("Device") || read_num(&dir.join("present")) == Some(0) {
                continue;
            }
            if matches!(kind.as_str(), "Mains" | "USB" | "USB-C" | "Wireless") || kind.starts_with("USB_") {
                on_ac |= read_num(&dir.join("online")).is_some_and(|v| v != 0);
                continue;
            }
            if kind != "Battery" || battery.is_some() {
                continue;
            }
            let status = read_word(&dir.join("status")).unwrap_or_default();
            let charging = status.eq_ignore_ascii_case("Charging");
            let (energy_now, energy_full) = (read_num(&dir.join("energy_now")), read_num(&dir.join("energy_full")));
            let (charge_now, charge_full) = (read_num(&dir.join("charge_now")), read_num(&dir.join("charge_full")));
            let percent = read_num(&dir.join("capacity"))
                .and_then(|v| (v <= 100).then_some(v as u8))
                .or_else(|| energy_now.zip(energy_full).and_then(|(n, f)| percent_of(n, f)))
                .or_else(|| charge_now.zip(charge_full).and_then(|(n, f)| percent_of(n, f)));
            let power = read_num(&dir.join("power_now"));
            let current = read_num(&dir.join("current_now"));
            let (stored, rate) = match (energy_now, power) {
                (Some(n), Some(r)) => (Some(n), Some(r)),
                _ => (charge_now, current),
            };
            let minutes_left = if charging {
                read_num(&dir.join("time_to_full_now")).map(|s| (s / 60).min(u64::from(u32::MAX)) as u32)
            } else if !status.eq_ignore_ascii_case("Discharging") {
                None
            } else if let Some(seconds) = read_num(&dir.join("time_to_empty_now")).filter(|s| *s > 0) {
                Some((seconds / 60).min(u64::from(u32::MAX)) as u32)
            } else if let (Some(n), Some(r)) = (stored, rate)
                && r > 0
            {
                Some((n as f64 / r as f64 * 60.0).round().min(u64::from(u32::MAX) as f64) as u32)
            } else {
                None
            };
            battery = Some(BatterySnapshot { present: true, percent, charging, on_ac, saver: false, minutes_left });
        }
        match battery {
            Some(mut b) => {
                b.on_ac = on_ac;
                // Some controllers briefly report discharge at the charging limit. Only the
                // adapter tells us whether we are unplugged, and its entry may come last.
                if b.on_ac && !b.charging {
                    b.minutes_left = None;
                }
                b
            }
            None => BatterySnapshot::default(),
        }
    }

    pub fn read() -> BatterySnapshot {
        read_battery_in(Path::new("/sys/class/power_supply"))
    }

    pub fn subscribe(callback: impl Fn(BatterySnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::poll(|b| Duration::from_secs(if b.present { 3 } else { 30 }), read, move |b| callback(*b))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn scratch(name: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!("rf-sysstatus-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn write(path: &std::path::Path, text: &str) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, text).unwrap();
        }

        #[test]
        fn a_battery_is_read_from_sysfs() {
            let root = scratch("battery-charging");
            write(&root.join("BAT0/type"), "Battery\n");
            write(&root.join("BAT0/capacity"), "80\n");
            write(&root.join("BAT0/status"), "Charging\n");
            write(&root.join("AC/type"), "Mains\n");
            write(&root.join("AC/online"), "1\n");
            assert_eq!(
                read_battery_in(&root),
                BatterySnapshot { present: true, percent: Some(80), charging: true, on_ac: true, saver: false, minutes_left: None }
            );
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn an_idle_charger_is_still_connected_when_the_battery_stops_charging() {
            let root = scratch("battery-idle");
            write(&root.join("BAT0/type"), "Battery");
            write(&root.join("BAT0/capacity"), "96");
            write(&root.join("BAT0/energy_now"), "43000000");
            write(&root.join("BAT0/power_now"), "250000");
            write(&root.join("AC/type"), "USB_PD");
            write(&root.join("AC/online"), "1");
            for status in ["Not charging", "Discharging", "Full"] {
                write(&root.join("BAT0/status"), status);
                let b = read_battery_in(&root);
                assert!(b.on_ac && !b.charging);
                assert_eq!(b.minutes_left, None);
            }
            write(&root.join("AC/online"), "0");
            write(&root.join("BAT0/status"), "Discharging");
            assert!(!read_battery_in(&root).on_ac);
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn a_mouse_and_an_empty_battery_bay_are_not_the_laptop_battery() {
            let root = scratch("battery-peripherals");
            write(&root.join("hid/type"), "Battery");
            write(&root.join("hid/scope"), "Device");
            write(&root.join("hid/capacity"), "30");
            write(&root.join("BAT1/type"), "Battery");
            write(&root.join("BAT1/present"), "0");
            assert_eq!(read_battery_in(&root), BatterySnapshot::default());
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn a_discharging_battery_gets_its_time_and_energy_or_charge_ratio() {
            let root = scratch("battery-energy");
            write(&root.join("BAT0/type"), "Battery\n");
            write(&root.join("BAT0/energy_now"), "40000000\n");
            write(&root.join("BAT0/energy_full"), "100000000\n");
            write(&root.join("BAT0/power_now"), "10000000\n");
            write(&root.join("BAT0/status"), "Discharging\n");
            write(&root.join("AC/type"), "Mains\n");
            write(&root.join("AC/online"), "0\n");
            assert_eq!(
                read_battery_in(&root),
                BatterySnapshot { present: true, percent: Some(40), charging: false, on_ac: false, saver: false, minutes_left: Some(240) }
            );
            let _ = std::fs::remove_dir_all(&root);

            let root = scratch("battery-charge");
            write(&root.join("BAT0/type"), "Battery\n");
            write(&root.join("BAT0/charge_now"), "2000000\n");
            write(&root.join("BAT0/charge_full"), "5000000\n");
            write(&root.join("BAT0/current_now"), "500000\n");
            write(&root.join("BAT0/status"), "Discharging\n");
            assert_eq!(read_battery_in(&root).minutes_left, Some(240));
            assert_eq!(read_battery_in(&root).percent, Some(40));
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn bad_or_missing_battery_data_is_not_panicking_or_invented() {
            let root = scratch("battery-empty");
            assert_eq!(read_battery_in(&root), BatterySnapshot::default());
            write(&root.join("BAT0/type"), "Battery\n");
            write(&root.join("BAT0/capacity"), "not a number\n");
            let b = read_battery_in(&root);
            assert!(b.present);
            assert_eq!(b.percent, None);
            assert_eq!(b.minutes_left, None);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

pub mod toggles;

pub mod wifi {
    use super::radio::Power;

    /// How a secured network lets a device in, as far as connecting from here goes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Auth {
        Wpa2,
        Wpa3,
        #[default]
        Other,
    }

    /// One network in range.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Network {
        pub ssid: String,
        pub bars: u8,
        pub secured: bool,
        pub profile: Option<String>,
        pub connected: bool,
        pub auth: Auth,
    }

    impl Network {
        pub fn known(&self) -> bool {
            self.profile.is_some()
        }
        pub fn needs_password(&self) -> bool {
            self.secured && self.profile.is_none()
        }
        pub fn takes_typed_password(&self) -> bool {
            self.needs_password() && self.auth != Auth::Other
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Listing {
        #[default]
        Ok,
        Denied,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Standard {
        pub generation: u8,
        pub six_ghz: bool,
    }

    impl Standard {
        pub fn name(self) -> String {
            format!("Wi-Fi {}", self.short())
        }
        pub fn short(self) -> String {
            format!("{}{}", self.generation, if self.generation == 6 && self.six_ghz { "E" } else { "" })
        }
    }

    pub fn generation_of_phy(phy: i32) -> Option<u8> {
        match phy {
            7 => Some(4),
            8 => Some(5),
            10 => Some(6),
            11 => Some(7),
            _ => None,
        }
    }

    pub fn is_six_ghz(khz: u32) -> bool {
        (5_925_000..=7_125_000).contains(&khz)
    }

    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct WifiSnapshot {
        pub available: bool,
        pub power: Power,
        pub networks: Vec<Network>,
        pub listing: Listing,
        pub standard: Option<Standard>,
        pub card_generation: Option<u8>,
    }

    impl WifiSnapshot {
        pub fn connected(&self) -> Option<&Network> {
            self.networks.iter().find(|n| n.connected)
        }
    }

    pub fn bars_of_quality(quality: u32) -> u8 {
        quality.min(100).div_ceil(20) as u8
    }

    pub fn ssid_text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim_matches('\0').to_string()
    }

    pub fn merged(raw: Vec<Network>) -> Vec<Network> {
        let mut out: Vec<Network> = Vec::new();
        for n in raw {
            if n.ssid.trim().is_empty() {
                continue;
            }
            match out.iter_mut().find(|o| o.ssid == n.ssid) {
                Some(o) => {
                    o.bars = o.bars.max(n.bars);
                    o.secured |= n.secured;
                    o.connected |= n.connected;
                    if o.profile.is_none() {
                        o.profile = n.profile;
                    }
                    if o.auth == Auth::Other {
                        o.auth = n.auth;
                    }
                }
                None => out.push(n),
            }
        }
        out.sort_by(|a, b| (b.connected, b.known(), b.bars).cmp(&(a.connected, a.known(), a.bars)).then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase())));
        out
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Way {
        Profile(String),
        Open,
    }

    pub fn way_to(n: &Network) -> Option<Way> {
        match (&n.profile, n.secured) {
            (Some(p), _) => Some(Way::Profile(p.clone())),
            (None, false) => Some(Way::Open),
            (None, true) => None,
        }
    }

    pub fn valid_password(password: &str) -> bool {
        ((8..=63).contains(&password.len()) || password.len() == 64 && password.bytes().all(|b| b.is_ascii_hexdigit()))
            && !password.contains(['\0', '\r', '\n'])
    }

    pub fn profile_xml(ssid: &str, auth: Auth, password: &str, auto: bool) -> Option<String> {
        let authentication = match auth {
            Auth::Wpa2 => "WPA2PSK",
            Auth::Wpa3 => "WPA3SAE",
            Auth::Other => return None,
        };
        let xml = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;");
        let hex: String = ssid.bytes().map(|b| format!("{b:02X}")).collect();
        let (name, key) = (xml(ssid), xml(password));
        let mode = if auto { "auto" } else { "manual" };
        Some(format!(
            "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security><authEncryption><authentication>{authentication}</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{key}</keyMaterial></sharedKey></security></MSM></WLANProfile>"
        ))
    }

    /// Only an explicit scan needs to wake the adapter. Normal refreshes
    /// read NetworkManager's cached list while the panel is open (#4875).
    pub struct Wifi {
        sub: super::Subscription,
        scan: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Wifi {
        pub fn scan(&self) {
            self.scan.store(true, std::sync::atomic::Ordering::Release);
            self.sub.refresh();
        }
    }

    pub fn subscribe(callback: impl Fn(&WifiSnapshot) + Send + Sync + 'static) -> Wifi {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let scan = Arc::new(AtomicBool::new(false));
        let requested = scan.clone();
        let sub = super::Subscription::poll(
            |s: &WifiSnapshot| std::time::Duration::from_secs(if s.available { 3 } else { 12 }),
            move || super::wireless::read(requested.swap(false, Ordering::AcqRel)), callback,
        );
        Wifi { sub, scan }
    }
    pub fn read_once() -> WifiSnapshot {
        super::wireless::read(false)
    }
    pub fn connect(ssid: &str) {
        let ssid = ssid.to_owned();
        std::thread::spawn(move || super::wireless::join(&ssid, None, true));
    }
    pub fn disconnect_from(ssid: &str) {
        let ssid = ssid.to_owned();
        std::thread::spawn(move || super::wireless::disconnect(&ssid));
    }
    pub fn connect_with_password(ssid: &str, password: &str, auto: bool) {
        if !valid_password(password) { return; }
        let (ssid, password) = (ssid.to_owned(), password.to_owned());
        std::thread::spawn(move || super::wireless::join(&ssid, Some(&password), auto));
    }
}

#[path = "../../rf-win/src/sysstatus/netspeed.rs"]
pub mod netspeed;
