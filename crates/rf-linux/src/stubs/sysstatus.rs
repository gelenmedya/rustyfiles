//! System status sources (sound, media, network, Bluetooth, battery, brightness) for the dock's
//! control centre and right island. Data types and pure helpers mirror `rf-win::sysstatus`; the
//! OS-backed reads and subscriptions are no-ops on Linux.

use std::sync::Arc;

use parking_lot::Mutex;

/// Stand-in for `windows::core::GUID` (used by `sysstatus::network::adapter_name` and
/// `sysstatus::toggles::{mode_of, overlay_of}`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GUID(pub u128);

impl GUID {
    pub const fn from_u128(v: u128) -> Self {
        GUID(v)
    }

    pub const fn zeroed() -> Self {
        GUID(0)
    }
}

/// The latest value of a source and the callbacks that follow it. Cloning gives another handle to the same hub.
pub struct Hub<T>(Arc<HubShared<T>>);

struct HubShared<T> {
    inner: Mutex<HubInner<T>>,
}

type Follower<T> = Arc<dyn Fn(&T) + Send + Sync>;

struct HubInner<T> {
    latest: Option<T>,
    subs: Vec<(u64, Follower<T>)>,
    next: u64,
}

impl<T> Clone for Hub<T> {
    fn clone(&self) -> Self {
        Hub(self.0.clone())
    }
}

impl<T: Clone + PartialEq + Send + 'static> Hub<T> {
    pub fn new() -> Hub<T> {
        Hub(Arc::new(HubShared { inner: Mutex::new(HubInner { latest: None, subs: Vec::new(), next: 1 }) }))
    }

    /// Stores `value` and tells every subscriber, unless it is what they were told last.
    pub fn publish(&self, value: T) {
        let subs: Vec<Follower<T>> = {
            let mut g = self.0.inner.lock();
            if g.latest.as_ref() == Some(&value) {
                return;
            }
            g.latest = Some(value.clone());
            g.subs.iter().map(|(_, f)| f.clone()).collect()
        };
        for f in subs {
            f(&value);
        }
    }

    /// What was published last (`None` before the first reading).
    pub fn latest(&self) -> Option<T> {
        self.0.inner.lock().latest.clone()
    }

    /// Drops the cached reading when no OS listener stays active.
    pub(crate) fn clear(&self) {
        self.0.inner.lock().latest = None;
    }

    /// Follows the hub.
    pub fn subscribe(&self, callback: impl Fn(&T) + Send + Sync + 'static) -> Subscription {
        let f: Follower<T> = Arc::new(callback);
        let (id, now) = {
            let mut g = self.0.inner.lock();
            let id = g.next;
            g.next += 1;
            g.subs.push((id, f.clone()));
            (id, g.latest.clone())
        };
        if let Some(v) = now {
            f(&v);
        }
        let hub = self.clone();
        Subscription { end: Some(Box::new(move || hub.0.inner.lock().subs.retain(|(i, _)| *i != id))) }
    }
}

impl<T: Clone + PartialEq + Send + 'static> Default for Hub<T> {
    fn default() -> Self {
        Hub::new()
    }
}

/// Following a source. Dropping it stops the callbacks.
#[must_use = "dropping a Subscription ends it"]
pub struct Subscription {
    end: Option<Box<dyn FnOnce() + Send>>,
}

impl Subscription {
    pub(crate) fn new(end: impl FnOnce() + Send + 'static) -> Subscription {
        Subscription { end: Some(Box::new(end)) }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.end.take() {
            f();
        }
    }
}

/// Writes that arrive faster than they can be made, kept to the last one.
#[derive(Debug)]
pub struct Latest<T> {
    pending: Option<T>,
    woken: bool,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Latest { pending: None, woken: false }
    }
}

impl<T> Latest<T> {
    pub fn push(&mut self, value: T) -> bool {
        self.pending = Some(value);
        !std::mem::replace(&mut self.woken, true)
    }

    pub fn take(&mut self) -> Option<T> {
        self.woken = false;
        self.pending.take()
    }
}

/// A [`Latest`] shared between the thread that pushes and the thread that takes.
pub(crate) struct Shared<T>(Mutex<Latest<T>>);

impl<T> Shared<T> {
    pub fn new() -> Arc<Shared<T>> {
        Arc::new(Shared(Mutex::new(Latest::default())))
    }

    pub fn push(&self, v: T) -> bool {
        self.0.lock().push(v)
    }

    pub fn take(&self) -> Option<T> {
        self.0.lock().take()
    }
}

/// Starts COM on the calling thread as a multithreaded apartment (no-op on Linux).
pub(crate) fn init_mta() {}

// ------------------------------------------------------------------ audio

pub mod audio {
    use super::Subscription;

    /// One output device.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Device {
        pub id: String,
        pub name: String,
        /// The one Windows plays to now.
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

    /// The slider's position (0.0 to 1.0) for a volume.
    pub fn volume_to_slider(volume: f32) -> f32 {
        clamp01(volume)
    }

    /// The volume to ask the endpoint for when the slider is at `fraction`.
    pub fn slider_to_volume(fraction: f32, steps: u32) -> f32 {
        let parts = if steps >= 2 { (steps - 1).min(100) } else { 100 };
        let f = clamp01(fraction);
        (f * parts as f32).round() / parts as f32
    }

    fn clamp01(v: f32) -> f32 {
        if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
    }

    /// The volume as the whole percent Windows shows.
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
            1..=50 => VolumeGlyph::Low,
            _ => VolumeGlyph::High,
        }
    }

    pub fn subscribe(_callback: impl Fn(&AudioSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::new(|| {})
    }

    pub fn snapshot() -> Option<AudioSnapshot> {
        None
    }

    pub fn set_volume(_fraction: f32) {}

    pub fn set_muted(_muted: bool) {}

    pub fn play_volume_feedback() {}

    pub fn set_default_output(_id: &str) {}

    pub fn can_switch_to(s: &AudioSnapshot, id: &str) -> bool {
        !id.is_empty() && s.devices.iter().any(|d| d.id == id && !d.default)
    }

    pub fn subscribe_input(_callback: impl Fn(&AudioSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::new(|| {})
    }

    pub fn input_snapshot() -> Option<AudioSnapshot> {
        None
    }

    pub fn set_input_volume(_fraction: f32) {}

    pub fn set_input_muted(_muted: bool) {}

    pub fn set_default_input(_id: &str) {}

    pub fn read_once() -> AudioSnapshot {
        AudioSnapshot::default()
    }

    pub fn read_input_once() -> AudioSnapshot {
        AudioSnapshot::default()
    }
}

// ------------------------------------------------------------------ bluetooth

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

    /// The devices with what is known of each by its address.
    pub fn with_details(mut devices: Vec<Device>, addresses: &[(String, String)], batteries: &[(String, u8)], audio: &[String], sound: &[(String, bool, bool)]) -> Vec<Device> {
        for d in &mut devices {
            d.address = addresses.iter().find(|(name, _)| *name == d.name).map(|(_, a)| a.clone());
            if let Some(a) = &d.address {
                d.battery = batteries.iter().find(|(b, _)| b == a).map(|(_, level)| *level);
                d.audio = audio.contains(a);
                (d.music, d.voice) = sound.iter().find(|(b, ..)| b == a).map_or((false, false), |&(_, music, voice)| (music, voice));
            }
        }
        let mut out: Vec<Device> = Vec::new();
        for d in devices {
            match out.iter_mut().find(|o| o.address.is_some() && o.address == d.address) {
                Some(first) => {
                    first.connected |= d.connected;
                    first.music |= d.music;
                    first.voice |= d.voice;
                    first.battery = first.battery.or(d.battery);
                    if d.name.chars().count() > first.name.chars().count() {
                        first.name = d.name;
                    }
                }
                None => out.push(d),
            }
        }
        for d in &mut out {
            if d.audio && !d.music && !d.voice {
                d.connected = false;
            }
        }
        out
    }

    /// The list of devices as it is shown: every paired device once, the connected ones first.
    pub fn devices_of(paired: Vec<String>, connected: &[String]) -> Vec<Device> {
        let mut out: Vec<Device> = connected.iter().map(|n| Device { name: n.clone(), connected: true, ..Default::default() }).collect();
        let mut rest: Vec<String> = paired.into_iter().filter(|n| !connected.contains(n)).collect();
        rest.sort_by_key(|n| n.to_lowercase());
        rest.dedup();
        out.extend(rest.into_iter().map(|name| Device { name, ..Default::default() }));
        out
    }

    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct BluetoothSnapshot {
        pub available: bool,
        pub power: Power,
        pub connected: Vec<String>,
        pub devices: Vec<Device>,
        pub version: Option<&'static str>,
    }

    pub fn subscribe(_callback: impl Fn(&BluetoothSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::new(|| {})
    }

    pub fn read_once() -> BluetoothSnapshot {
        BluetoothSnapshot::default()
    }
}

// ------------------------------------------------------------------ brightness

pub mod brightness {

    /// What the slider draws the brightness from.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct BrightnessSnapshot {
        pub available: bool,
        pub min: u32,
        pub value: u32,
        pub max: u32,
    }

    impl BrightnessSnapshot {
        /// The slider's position, 0.0 to 1.0.
        pub fn fraction(&self) -> f32 {
            to_fraction(self.min, self.value, self.max)
        }

        /// The monitor's own value for the slider at `fraction`.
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

    /// The open monitor.
    pub struct Brightness;

    impl Brightness {
        pub fn set(&self, _value: u32) {}
    }

    pub fn open(_callback: impl Fn(&BrightnessSnapshot) + Send + 'static) -> Brightness {
        Brightness
    }

    pub fn read_once() -> BrightnessSnapshot {
        BrightnessSnapshot::default()
    }

    /// The open displays.
    pub struct Screens;

    impl Screens {
        pub fn set(&self, _index: usize, _value: u32) {}
    }

    /// The displays in the order of the panel's rows: the primary one first.
    pub fn primary_first<T: PartialEq + Copy>(all: Vec<T>, primary: T) -> Vec<T> {
        let mut out: Vec<T> = all.iter().copied().filter(|m| *m == primary).take(1).collect();
        out.extend(all.into_iter().filter(|m| *m != primary));
        out
    }

    /// The level a laptop's panel is at.
    pub fn lcd_level(on_mains: u8, on_battery: u8, mains_now: bool) -> u32 {
        u32::from(if mains_now { on_mains } else { on_battery }.min(100))
    }

    pub fn open_all(_callback: impl Fn(&[BrightnessSnapshot]) + Send + 'static) -> Screens {
        Screens
    }
}

// ------------------------------------------------------------------ btaudio

pub mod btaudio {
    fn is_hex12(s: &[u8]) -> bool {
        s.len() == 12 && s.iter().all(u8::is_ascii_hexdigit)
    }

    /// A device's address from the id WinRT gives it.
    pub fn address_of_winrt_id(id: &str) -> Option<String> {
        let tail = id.rsplit('-').next()?;
        let hex: String = tail.chars().filter(|c| *c != ':').collect();
        (tail.len() == 17 && is_hex12(hex.as_bytes())).then(|| hex.to_ascii_uppercase())
    }

    /// A device's address in a device-tree id or an audio filter's id.
    pub fn address_in(id: &str) -> Option<String> {
        let b = id.as_bytes();
        let mut found = None;
        for i in 0..b.len().saturating_sub(11) {
            if !is_hex12(&b[i..i + 12]) || b.get(i + 12).is_some_and(u8::is_ascii_alphanumeric) {
                continue;
            }
            let before = &b[..i];
            if before.last() == Some(&b'&') || (before.len() >= 4 && before[before.len() - 4..].eq_ignore_ascii_case(b"dev_")) {
                found = Some(id[i..i + 12].to_ascii_uppercase());
            }
        }
        found
    }

    pub fn battery_levels() -> Vec<(String, u8)> {
        Vec::new()
    }

    pub fn adapter_present() -> bool {
        false
    }

    pub fn adapter_lmp_version() -> Option<u8> {
        None
    }

    /// The Bluetooth version an LMP version stands for.
    pub fn version_of_lmp(lmp: u8) -> Option<&'static str> {
        Some(match lmp {
            3 => "2.0",
            4 => "2.1",
            5 => "3.0",
            6 => "4.0",
            7 => "4.1",
            8 => "4.2",
            9 => "5.0",
            10 => "5.1",
            11 => "5.2",
            12 => "5.3",
            13 => "5.4",
            14 => "6.0",
            15 => "6.1",
            _ => return None,
        })
    }

    #[derive(Clone, Debug, Default)]
    pub struct Sound {
        pub address: Option<String>,
        pub filter: String,
        pub capture: bool,
        pub active: bool,
        pub container: Option<[u8; 16]>,
    }

    pub fn sound_links(ends: &[Sound]) -> Vec<(String, bool, bool)> {
        let a2dp = "0000110b";
        audio_of(ends)
            .into_iter()
            .map(|address| {
                let mine: Vec<&Sound> = ends.iter().filter(|e| e.address.as_ref() == Some(&address)).collect();
                let music = mine.iter().any(|e| !e.capture && e.active && e.filter.contains(a2dp));
                let voice = mine.iter().filter_map(|e| e.container).any(|c| ends.iter().any(|m| m.capture && m.active && m.container == Some(c)));
                (address, music, voice)
            })
            .collect()
    }

    pub fn audio_of(ends: &[Sound]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for address in ends.iter().filter_map(|e| e.address.as_ref()) {
            if !out.contains(address) {
                out.push(address.clone());
            }
        }
        out
    }

    pub fn owner<'a>(end: &'a Sound, ends: &'a [Sound]) -> Option<&'a str> {
        end.address.as_deref().or_else(|| {
            let container = end.container?;
            ends.iter().filter(|o| o.container == Some(container)).find_map(|o| o.address.as_deref())
        })
    }

    pub fn sounds() -> Vec<Sound> {
        Vec::new()
    }

    pub fn set_connected(_address: &str, _connect: bool) -> Result<usize, String> {
        Ok(0)
    }
}

// ------------------------------------------------------------------ hyperwatch

pub mod hyperwatch {
    use super::Subscription;

    /// What the watch tells.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Signal {
        UserKey,
        PanelBrightness(u32),
    }

    /// Whether a virtual-key code is one of the volume and media keys. Pure.
    pub fn is_user_key(vk: u16) -> bool {
        (0xAD..=0xB3).contains(&vk)
    }

    /// The percentage in a brightness notification's data. Pure.
    pub fn brightness_of(data: &[u8]) -> Option<u32> {
        let b: [u8; 4] = data.get(..4)?.try_into().ok()?;
        let v = u32::from_le_bytes(b);
        (v <= 100).then_some(v)
    }

    pub fn start(_callback: impl Fn(Signal) + Send + 'static) -> Subscription {
        Subscription::new(|| {})
    }
}

// ------------------------------------------------------------------ media

pub mod media {
    use std::sync::Arc;
    use std::time::Duration;

    /// The side of the square the artwork is cut down to, in px.
    pub const ART_PX: u32 = 128;

    /// A decoded picture: BGRA bytes, straight alpha, `size` x `size`.
    #[derive(Debug)]
    pub struct Artwork {
        pub size: u32,
        pub bgra: Vec<u8>,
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
    }

    /// Where a track is: how long it is, and where it stood at `at`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Timeline {
        pub duration_ms: u64,
        pub position_ms: u64,
        pub at: std::time::Instant,
    }

    impl Timeline {
        pub fn position_at(&self, now: std::time::Instant, playing: bool) -> u64 {
            let moved = if playing { now.saturating_duration_since(self.at).as_millis() as u64 } else { 0 };
            (self.position_ms + moved).min(self.duration_ms)
        }

        pub fn fraction_at(&self, now: std::time::Instant, playing: bool) -> f32 {
            if self.duration_ms == 0 { 0.0 } else { self.position_at(now, playing) as f32 / self.duration_ms as f32 }
        }
    }

    pub fn timeline_of(start: i64, end: i64, position: i64, age: i64, now: std::time::Instant) -> Option<Timeline> {
        let length = end.checked_sub(start).filter(|l| *l > 0)?;
        let at = now.checked_sub(Duration::from_nanos(age.max(0) as u64 * 100)).unwrap_or(now);
        Some(Timeline { duration_ms: (length / 10_000) as u64, position_ms: ((position - start).clamp(0, length) / 10_000) as u64, at })
    }

    /// A time as a player writes it: "0:07", "3:25", "1:02:45".
    pub fn clock(ms: u64) -> String {
        let s = ms / 1000;
        if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
    }

    /// What the three buttons do.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Transport {
        Previous,
        PlayPause,
        Next,
    }

    /// What a picture was decoded for: (program, title, artist).
    pub type ArtKey = (String, String, String);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ArtNext {
        Done,
        RetryLater,
    }

    /// The cover the card shows and which track it belongs to.
    #[derive(Debug, Default)]
    pub struct ArtState {
        key: Option<ArtKey>,
        art: Option<Arc<Artwork>>,
        fresh: bool,
        misses: u8,
        next_id: u64,
    }

    impl ArtState {
        pub fn new() -> Self {
            ArtState { next_id: 1, ..Default::default() }
        }

        pub fn picture(&self) -> Option<Arc<Artwork>> {
            self.art.clone()
        }

        pub fn needs_decode(&self, key: &ArtKey) -> bool {
            self.key.as_ref() != Some(key) || !self.fresh
        }

        pub fn clear(&mut self) {
            self.key = None;
            self.art = None;
            self.fresh = false;
            self.misses = 0;
        }

        pub fn offer(&mut self, key: ArtKey, decoded: Option<(Vec<u8>, u32)>) -> ArtNext {
            let same_app = self.key.as_ref().is_some_and(|k| k.0 == key.0);
            if self.key.as_ref() != Some(&key) {
                self.misses = 0;
            }
            self.key = Some(key);
            match decoded {
                Some((bgra, size)) => {
                    let id = self.next_id;
                    self.next_id += 1;
                    self.art = Some(Arc::new(Artwork { size, bgra, id }));
                    self.fresh = true;
                    self.misses = 0;
                    ArtNext::Done
                }
                None => {
                    self.fresh = false;
                    self.misses = self.misses.saturating_add(1);
                    if same_app && self.art.is_some() && self.misses < 2 {
                        ArtNext::RetryLater
                    } else {
                        self.art = None;
                        ArtNext::Done
                    }
                }
            }
        }
    }

    /// A short name for the program of a session from its AppUserModelID.
    pub fn app_name(aumid: &str) -> String {
        let s = aumid.trim();
        let tail = s.rsplit_once('!').map_or(s, |(_, app)| app);
        let tail = tail.rsplit(['\\', '/']).next().unwrap_or(tail);
        let lower = tail.to_ascii_lowercase();
        let tail = if lower.ends_with(".exe") { &tail[..tail.len() - 4] } else { tail };
        let tail = if s.contains('!') { tail } else { tail.split('_').next().unwrap_or(tail) };
        let name = tail.rsplit('.').find(|p| !p.is_empty()).unwrap_or(tail);
        let mut chars = name.chars();
        match chars.next() {
            Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    }

    /// BGRA (straight alpha) from RGBA, in place.
    pub fn rgba_to_bgra(px: &mut [u8]) {
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
    }

    /// Decodes a picture file's bytes to a square `size` x `size` BGRA bitmap.
    pub fn decode_artwork(bytes: &[u8], size: u32, id: u64) -> Option<Artwork> {
        let img = image::load_from_memory(bytes).ok()?;
        let fitted = img.resize_to_fill(size, size, image::imageops::FilterType::Triangle);
        let mut rgba = fitted.to_rgba8().into_raw();
        rgba_to_bgra(&mut rgba);
        Some(Artwork { size, bgra: rgba, id })
    }

    /// The follower's end: dropping it stops the thread. Also takes the user's clicks on the buttons.
    pub struct Media;

    impl Media {
        pub fn transport(&self, _t: Transport) {}

        pub fn next_source(&self) {}
    }

    pub fn subscribe(_callback: impl Fn(&MediaSnapshot) + Send + Sync + 'static) -> Media {
        Media
    }

    pub fn read_once() -> MediaSnapshot {
        MediaSnapshot::default()
    }

    pub fn next_source(count: usize, shown: Option<usize>) -> Option<usize> {
        (count > 0).then(|| shown.map_or(0, |i| (i + 1) % count))
    }
}

// ------------------------------------------------------------------ network

pub mod network {
    use super::{GUID, Subscription};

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
        Internet,
    }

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

    /// Whose a name server is.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DnsOwner {
        Router,
        Known(&'static str),
        Local,
        Other,
    }

    /// The public name servers people set by hand, by their operators.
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

    /// Whose the name server `server` is, on a connection whose gateway is `gateway`.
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

    /// The address of the modem's own pages, for a gateway that has an IPv4 address.
    pub fn router_page(gateway: &str) -> Option<String> {
        gateway.trim().parse::<std::net::Ipv4Addr>().ok().map(|ip| format!("http://{ip}"))
    }

    /// An adapter's GUID as Windows' table of adapters names it.
    pub fn adapter_name(id: &GUID) -> String {
        format!("{{{:032X}}}", id.0)
    }

    /// Which symbol the island shows for the network.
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
            _ if s.reach == Reach::Local => NetworkGlyph::NoInternet,
            Link::Ethernet => NetworkGlyph::Ethernet,
            Link::WiFi { bars, .. } => NetworkGlyph::WiFi(wifi_steps(*bars)),
            Link::Cellular | Link::Other => NetworkGlyph::Other,
        }
    }

    /// Windows' 0..=5 bars as the 0..=3 steps of the symbols.
    pub fn wifi_steps(bars: u8) -> u8 {
        match bars {
            0 => 0,
            1 | 2 => 1,
            3 | 4 => 2,
            _ => 3,
        }
    }

    /// `IanaInterfaceType` of an adapter, to the kind of link it is.
    pub fn link_of_iana(iana: u32) -> &'static str {
        match iana {
            6 => "ethernet",
            71 => "wifi",
            243 | 244 => "cellular",
            _ => "other",
        }
    }

    pub fn subscribe(_callback: impl Fn(&NetworkSnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::new(|| {})
    }

    pub fn snapshot() -> Option<NetworkSnapshot> {
        None
    }

    pub fn refresh() {}

    pub fn read_once() -> NetworkSnapshot {
        NetworkSnapshot::default()
    }
}

// ------------------------------------------------------------------ inuse

pub mod inuse {
    /// The programs using each of the two now, by a short name.
    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct InUse {
        pub microphone: Vec<String>,
        pub camera: Vec<String>,
    }

    impl InUse {
        pub fn any(&self) -> bool {
            !self.microphone.is_empty() || !self.camera.is_empty()
        }
    }

    /// A program's short name from its key in the consent store.
    pub fn app_name(key: &str, packaged: bool) -> String {
        if packaged {
            let family = key.split('_').next().unwrap_or(key);
            return family.rsplit('.').next().unwrap_or(family).to_string();
        }
        let file = key.rsplit('#').next().unwrap_or(key);
        let stem = if file.len() > 4 && file.to_ascii_lowercase().ends_with(".exe") { &file[..file.len() - 4] } else { file };
        stem.to_string()
    }

    /// In use now: it began and has not stopped.
    pub fn is_in_use(start: u64, stop: u64) -> bool {
        start != 0 && stop == 0
    }

    /// Reads who is using the microphone and the camera now.
    pub fn read() -> InUse {
        InUse::default()
    }
}

// ------------------------------------------------------------------ power

pub mod power {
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

    /// Reads the battery now.
    pub fn read() -> BatterySnapshot {
        BatterySnapshot::default()
    }

    /// Follows the battery.
    pub fn subscribe(_callback: impl Fn(BatterySnapshot) + Send + Sync + 'static) -> Subscription {
        Subscription::new(|| {})
    }
}

// ------------------------------------------------------------------ radio

pub mod radio {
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
        Disabled,
    }

    /// What a press on a radio's button asks for.
    pub fn toggled(now: Power) -> Option<bool> {
        match now {
            Power::Off => Some(true),
            Power::On => Some(false),
            Power::Disabled => None,
        }
    }

    /// Reads the radio once on the calling thread.
    pub fn read_once(_kind: Kind) -> Option<Power> {
        None
    }

    /// Switches the radio on the calling thread and waits for the answer.
    pub fn set_blocking(_kind: Kind, _on: bool) -> Result<(), String> {
        Err("not available on Linux".to_string())
    }

    /// The user pressed a radio's button: switches it on a thread of its own and returns at once.
    pub fn set(_kind: Kind, _on: bool) {}
}

// ------------------------------------------------------------------ toggles

pub mod toggles {
    use super::GUID;

    /// The two values of a mode, as Windows' own Settings write them (1 is light).
    pub fn theme_values(dark: bool) -> [(&'static str, u32); 2] {
        let light = u32::from(!dark);
        [("AppsUseLightTheme", light), ("SystemUsesLightTheme", light)]
    }

    /// Whether programs are in dark mode now.
    pub fn is_dark() -> bool {
        false
    }

    /// The user pressed the button: switches dark or light.
    pub fn set_dark(_dark: bool) {}

    pub fn is_awake() -> bool {
        false
    }

    /// The user pressed the button: holds the screen and the PC awake, or lets go.
    pub fn set_awake(_on: bool) {}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PowerMode {
        Efficiency,
        Balanced,
        Performance,
    }

    const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
    const PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);

    /// The mode an overlay is.
    pub fn mode_of(overlay: &GUID) -> PowerMode {
        if *overlay == EFFICIENCY {
            PowerMode::Efficiency
        } else if *overlay == PERFORMANCE {
            PowerMode::Performance
        } else {
            PowerMode::Balanced
        }
    }

    pub fn overlay_of(mode: PowerMode) -> GUID {
        match mode {
            PowerMode::Efficiency => EFFICIENCY,
            PowerMode::Balanced => GUID::zeroed(),
            PowerMode::Performance => PERFORMANCE,
        }
    }

    /// What a press on the button goes to: balanced, performance, efficiency, and round again.
    pub fn next_mode(now: PowerMode) -> PowerMode {
        match now {
            PowerMode::Balanced => PowerMode::Performance,
            PowerMode::Performance => PowerMode::Efficiency,
            PowerMode::Efficiency => PowerMode::Balanced,
        }
    }

    /// The power mode now; `None` where there is none to tell.
    pub fn power_mode() -> Option<PowerMode> {
        None
    }

    /// The user pressed the button: asks for that power mode. True when taken.
    pub fn set_power_mode(_mode: PowerMode) -> bool {
        false
    }
}

// ------------------------------------------------------------------ wifi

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

    /// Whether Windows gave the list of networks.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub enum Listing {
        #[default]
        Ok,
        Denied,
    }

    /// The standard of the connection in use.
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

    /// The Wi-Fi generation of a radio type Windows reports.
    pub fn generation_of_phy(phy: i32) -> Option<u8> {
        match phy {
            7 => Some(4),
            8 => Some(5),
            10 => Some(6),
            11 => Some(7),
            _ => None,
        }
    }

    /// Whether a channel's centre frequency (kHz) is in the 6 GHz band.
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

    /// Windows' signal quality (0 to 100) as the 0 to 5 bars of its symbol.
    pub fn bars_of_quality(quality: u32) -> u8 {
        quality.min(100).div_ceil(20) as u8
    }

    /// A network's name from the bytes it sends.
    pub fn ssid_text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim_matches('\0').to_string()
    }

    /// The list as it is shown, from the entries Windows gives.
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
        out.sort_by(|a, b| {
            (b.connected, b.known(), b.bars).cmp(&(a.connected, a.known(), a.bars)).then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
        });
        out
    }

    pub fn read_once() -> WifiSnapshot {
        WifiSnapshot::default()
    }

    /// The follower of [`subscribe`]. Dropping it ends its thread.
    pub struct Wifi;

    impl Wifi {
        pub fn scan(&self) {}
    }

    pub fn subscribe(_callback: impl Fn(&WifiSnapshot) + Send + Sync + 'static) -> Wifi {
        Wifi
    }

    /// How a network is connected.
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

    /// A password a home network can have: 8 to 63 characters.
    pub fn valid_password(password: &str) -> bool {
        (8..=63).contains(&password.chars().count())
    }

    fn xml_text(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
    }

    /// The profile Windows keeps for a home network.
    pub fn profile_xml(ssid: &str, auth: Auth, password: &str, auto: bool) -> Option<String> {
        let authentication = match auth {
            Auth::Wpa2 => "WPA2PSK",
            Auth::Wpa3 => "WPA3SAE",
            Auth::Other => return None,
        };
        let hex: String = ssid.bytes().map(|b| format!("{b:02X}")).collect();
        let (name, key) = (xml_text(ssid), xml_text(password));
        let mode = if auto { "auto" } else { "manual" };
        Some(format!(
            "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{name}</name></SSID></SSIDConfig>\
<connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security><authEncryption><authentication>{authentication}</authentication><encryption>AES</encryption>\
<useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{key}</keyMaterial></sharedKey></security></MSM></WLANProfile>"
        ))
    }

    pub fn connect_with_password(_ssid: &str, _password: &str, _auto: bool) {}

    pub fn connect(_ssid: &str) {}

    pub fn disconnect() {}
}
