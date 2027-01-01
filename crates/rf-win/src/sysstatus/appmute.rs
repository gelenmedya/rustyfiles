//! Which programs are muted in Windows' volume mixer: the Dock marks their icons (issue 8622). A program can be muted in Windows' own
//! mixer as well, and Windows remembers the mute when the program is started again, so the mark follows the system and not our clicks.
//!
//! ONE THREAD, started by the first [`subscribe`] and kept for the life of the process, like `audio`'s and by the same rules: the
//! callbacks only post a message, and everything is registered, unregistered and read on the thread. Nothing is polled. A session that
//! comes or goes and a device that changes make the list of sessions anew once the burst is over; of a change of the level only one that
//! turns the mute on or off is heard (a slider that is dragged tells of every step).

#![allow(non_snake_case)] // the callbacks keep the names of their COM methods

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AudioSessionDisconnectReason, AudioSessionState, AudioSessionStateExpired, DEVICE_STATE, EDataFlow, ERole, IAudioSessionControl, IAudioSessionEvents, IAudioSessionEvents_Impl,
    IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::{BOOL, GUID, PCWSTR, Ref, implement};

use super::{Hub, Subscription};
use crate::appvolume::{self, Session};

/// The processes that play sound, each with whether all its sessions are muted. Empty while none is: then there is nothing to mark, and
/// sounds that come and go tell nobody.
pub type Sounds = Vec<(u32, bool)>;

/// How long the events of one change (a browser opens several sessions at once) are waited for.
const BURST: Duration = Duration::from_millis(150);

enum Msg {
    /// Sessions or devices came or went.
    Sessions,
    /// A session was muted or is heard again.
    Mute,
}

/// Follows the mutes: `callback` gets the newest list, at once when there is one, from this module's thread.
pub fn subscribe(callback: impl Fn(&Sounds) + Send + Sync + 'static) -> Subscription {
    static HUB: OnceLock<Hub<Sounds>> = OnceLock::new();
    let hub = HUB.get_or_init(|| {
        let hub = Hub::new();
        let (tx, rx) = channel();
        let for_thread = hub.clone();
        if let Err(e) = std::thread::Builder::new().name("rf-appmute".into()).spawn(move || run(rx, tx, for_thread)) {
            log::warn!("appmute: the thread did not start: {e}");
        }
        hub
    });
    hub.subscribe(callback)
}

/// The list as it is published, from the sessions as they were read (process, muted). A process with one session that is heard is heard.
fn sounds_of(sessions: impl IntoIterator<Item = (u32, bool)>) -> Sounds {
    let mut by_pid: BTreeMap<u32, bool> = BTreeMap::new();
    for (pid, muted) in sessions {
        by_pid.entry(pid).and_modify(|all| *all &= muted).or_insert(muted);
    }
    if by_pid.values().any(|m| *m) { by_pid.into_iter().collect() } else { Vec::new() }
}

/// The sessions there are, with our callbacks on them; dropping it takes the callbacks off.
struct Watch {
    managers: Vec<(IAudioSessionManager2, IAudioSessionNotification)>,
    sessions: Vec<(Session, IAudioSessionEvents)>,
}

impl Watch {
    fn attach(en: &IMMDeviceEnumerator, tx: &Sender<Msg>) -> Watch {
        let mut w = Watch { managers: Vec::new(), sessions: Vec::new() };
        for (_, dev) in appvolume::endpoints(en) {
            // SAFETY: COM calls on interfaces this thread owns; each result is checked.
            unsafe {
                let Ok(manager) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                // (before the sessions are listed: one that comes in between is then told of)
                let created: IAudioSessionNotification = Created { tx: tx.clone() }.into();
                let told = manager.RegisterSessionNotification(&created).is_ok();
                for s in appvolume::manager_sessions(&manager, false) {
                    let muted = Arc::new(AtomicBool::new(false));
                    let events: IAudioSessionEvents = SessionEvents { tx: tx.clone(), muted: muted.clone() }.into();
                    if s.control.RegisterAudioSessionNotification(&events).is_ok() {
                        muted.store(appvolume::level_of(&s).is_some_and(|l| l.muted), Ordering::Relaxed);
                        w.sessions.push((s, events));
                    }
                }
                if told {
                    w.managers.push((manager, created));
                }
            }
        }
        w
    }

    fn sounds(&self) -> Sounds {
        sounds_of(self.sessions.iter().filter_map(|(s, _)| Some((s.pid, appvolume::level_of(s)?.muted))))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: each callback comes off the interface it was put on.
        unsafe {
            for (s, events) in &self.sessions {
                let _ = s.control.UnregisterAudioSessionNotification(events);
            }
            for (manager, created) in &self.managers {
                let _ = manager.UnregisterSessionNotification(created);
            }
        }
    }
}

fn run(rx: Receiver<Msg>, tx: Sender<Msg>, hub: Hub<Sounds>) {
    let Some(en) = appvolume::enumerator() else {
        log::warn!("appmute: no device enumerator");
        return;
    };
    let devices: IMMNotificationClient = DeviceEvents { tx: tx.clone() }.into();
    // SAFETY: the callback is kept by this function, which ends only with the process.
    if let Err(e) = unsafe { en.RegisterEndpointNotificationCallback(&devices) } {
        log::debug!("appmute: no device notifications: {e}");
    }
    let mut watch = Watch::attach(&en, &tx);
    hub.publish(watch.sounds());
    while let Ok(msg) = rx.recv() {
        if matches!(msg, Msg::Sessions) {
            while rx.recv_timeout(BURST).is_ok() {}
            // (the old callbacks come off first)
            drop(watch);
            watch = Watch::attach(&en, &tx);
        }
        hub.publish(watch.sounds());
    }
}

// ------------------------------------------------------------------ the callbacks (post a message, nothing else)

#[implement(IAudioSessionNotification)]
struct Created {
    tx: Sender<Msg>,
}

impl IAudioSessionNotification_Impl for Created_Impl {
    fn OnSessionCreated(&self, _new: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Sessions);
        Ok(())
    }
}

#[implement(IAudioSessionEvents)]
struct SessionEvents {
    tx: Sender<Msg>,
    muted: Arc<AtomicBool>,
}

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _name: &PCWSTR, _context: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _path: &PCWSTR, _context: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _volume: f32, mute: BOOL, _context: *const GUID) -> windows::core::Result<()> {
        if self.muted.swap(mute.as_bool(), Ordering::Relaxed) != mute.as_bool() {
            let _ = self.tx.send(Msg::Mute);
        }
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _count: u32, _volumes: *const f32, _changed: u32, _context: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _group: *const GUID, _context: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    // (a pause and the sound after it are changes of state too: only the end of the session matters here)
    fn OnStateChanged(&self, state: AudioSessionState) -> windows::core::Result<()> {
        if state == AudioSessionStateExpired {
            let _ = self.tx.send(Msg::Sessions);
        }
        Ok(())
    }
    fn OnSessionDisconnected(&self, _reason: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Sessions);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    tx: Sender<Msg>,
}

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Sessions);
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Sessions);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Sessions);
        Ok(())
    }
    // (the sessions of every device are followed, whichever is the default one)
    fn OnDefaultDeviceChanged(&self, _flow: EDataFlow, _role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::sounds_of;

    #[test]
    fn a_program_is_muted_when_all_its_sounds_are_and_nothing_is_told_while_none_is() {
        assert!(sounds_of([(7, false), (9, false)]).is_empty(), "nothing to mark");
        assert!(sounds_of([]).is_empty());
        assert_eq!(sounds_of([(9, true), (7, false), (9, true)]), [(7, false), (9, true)]);
        assert!(sounds_of([(9, true), (9, false)]).is_empty(), "one of its sounds is heard");
    }
}
