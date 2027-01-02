//! Which HyperIsland events the user chooses to hide (`dock_hyperisland_hidden`, discussion 7484).
//! Everything is shown until its key is in the list, and any future activity kind not listed here stays shown by default.

use super::Kind;

/// An individual HyperIsland event or category that can be hidden in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventItem {
    Volume,
    Brightness,
    MusicTrack,
    MusicPlay,
    MusicPause,
    Headset,
    Power,
    Language,
    SafeToRemove,
    Transfer,
    AddOn,
}

impl EventItem {
    /// Every hideable HyperIsland event, in Settings display order.
    pub const ALL: [EventItem; 11] = [
        EventItem::Volume,
        EventItem::Brightness,
        EventItem::MusicTrack,
        EventItem::MusicPlay,
        EventItem::MusicPause,
        EventItem::Headset,
        EventItem::Power,
        EventItem::Language,
        EventItem::SafeToRemove,
        EventItem::Transfer,
        EventItem::AddOn,
    ];

    /// Stable key stored in `dock_hyperisland_hidden`.
    pub const fn key(self) -> &'static str {
        match self {
            EventItem::Volume => "volume",
            EventItem::Brightness => "brightness",
            EventItem::MusicTrack => "music.track",
            EventItem::MusicPlay => "music.play",
            EventItem::MusicPause => "music.pause",
            EventItem::Headset => "headset",
            EventItem::Power => "power",
            EventItem::Language => "language",
            EventItem::SafeToRemove => "eject",
            EventItem::Transfer => "transfer",
            EventItem::AddOn => "addon",
        }
    }

    /// Bit position used by [`hidden_mask`].
    pub const fn bit(self) -> u32 {
        match self {
            EventItem::Volume => 1 << 0,
            EventItem::Brightness => 1 << 1,
            EventItem::MusicTrack => 1 << 2,
            EventItem::MusicPlay => 1 << 3,
            EventItem::MusicPause => 1 << 4,
            EventItem::Headset => 1 << 5,
            EventItem::Power => 1 << 6,
            EventItem::Language => 1 << 7,
            EventItem::SafeToRemove => 1 << 8,
            EventItem::Transfer => 1 << 9,
            EventItem::AddOn => 1 << 10,
        }
    }
}

/// Whether `item` is listed as hidden.
pub fn is_hidden(hidden: &[String], item: EventItem) -> bool {
    let key = item.key();
    hidden.iter().any(|h| h == key)
}

/// Returns `hidden` with `item` added (`hide == true`) or removed (`hide == false`).
pub fn with_hidden(hidden: &[String], item: EventItem, hide: bool) -> Vec<String> {
    let key = item.key();
    let mut out: Vec<String> = hidden.iter().filter(|h| h.as_str() != key).cloned().collect();
    if hide {
        out.push(key.to_string());
    }
    out
}

/// Packs `dock_hyperisland_hidden` into a bitmask (`1` bit = hidden; `0` = all shown). Unknown keys are ignored.
pub fn hidden_mask(hidden: &[String]) -> u32 {
    let mut mask = 0u32;
    for item in EventItem::ALL {
        if is_hidden(hidden, item) {
            mask |= item.bit();
        }
    }
    mask
}

/// Whether `item` is enabled under `mask` (from [`hidden_mask`]).
pub const fn mask_allows(mask: u32, item: EventItem) -> bool {
    mask & item.bit() == 0
}

/// Whether an activity of `kind` is enabled under `mask`. Music sub-events (`music.track`, `music.play`, `music.pause`)
/// are also checked individually where media alerts are produced; here `Kind::Music` stays allowed while any of the three is on.
/// Any future `Kind` added elsewhere stays shown by default.
pub const fn mask_allows_kind(mask: u32, kind: Kind) -> bool {
    match kind {
        Kind::Volume => mask_allows(mask, EventItem::Volume),
        Kind::Brightness => mask_allows(mask, EventItem::Brightness),
        Kind::Headset => mask_allows(mask, EventItem::Headset),
        Kind::Power => mask_allows(mask, EventItem::Power),
        Kind::Language => mask_allows(mask, EventItem::Language),
        Kind::SafeToRemove => mask_allows(mask, EventItem::SafeToRemove),
        Kind::Transfer => mask_allows(mask, EventItem::Transfer),
        Kind::AddOn => mask_allows(mask, EventItem::AddOn),
        Kind::Music => {
            mask_allows(mask, EventItem::MusicTrack)
                || mask_allows(mask, EventItem::MusicPlay)
                || mask_allows(mask, EventItem::MusicPause)
        }
        // Lock keys have their own opt-in switch (`dock_hyperisland_lock_keys`).
        Kind::LockKey => true,
        // Forward-compatible: new kinds (e.g. timers or login codes) stay shown unless explicitly opted out.
        #[allow(unreachable_patterns)]
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_event_has_a_distinct_key_and_bit() {
        let keys: HashSet<&str> = EventItem::ALL.iter().map(|i| i.key()).collect();
        assert_eq!(keys.len(), EventItem::ALL.len());
        let mut combined = 0u32;
        for item in EventItem::ALL {
            assert_eq!(item.bit().count_ones(), 1, "{item:?} must use a single bit");
            assert_eq!(combined & item.bit(), 0, "{item:?} shares a bit");
            combined |= item.bit();
        }
    }

    #[test]
    fn hiding_and_showing_events_updates_the_list_cleanly() {
        let list = with_hidden(&[], EventItem::MusicTrack, true);
        assert_eq!(list, ["music.track"]);
        assert!(is_hidden(&list, EventItem::MusicTrack));
        assert!(!is_hidden(&list, EventItem::MusicPlay));
        let again = with_hidden(&list, EventItem::MusicTrack, true);
        assert_eq!(again, ["music.track"], "hiding twice does not duplicate the key");
        let shown = with_hidden(&again, EventItem::MusicTrack, false);
        assert!(shown.is_empty());
    }

    #[test]
    fn hidden_mask_gates_each_event_and_unknown_keys_are_ignored() {
        let hidden = vec!["volume".into(), "music.track".into(), "addon".into(), "future.unknown".into()];
        let mask = hidden_mask(&hidden);
        assert!(!mask_allows(mask, EventItem::Volume));
        assert!(!mask_allows_kind(mask, Kind::Volume));
        assert!(!mask_allows(mask, EventItem::MusicTrack));
        assert!(mask_allows(mask, EventItem::MusicPlay));
        assert!(mask_allows(mask, EventItem::MusicPause));
        assert!(mask_allows_kind(mask, Kind::Music), "music stays allowed while play or pause is still on");
        assert!(!mask_allows_kind(mask, Kind::AddOn));
        assert!(mask_allows_kind(mask, Kind::Brightness));
        assert!(mask_allows_kind(mask, Kind::LockKey));

        let all_music_hidden = vec!["music.track".into(), "music.play".into(), "music.pause".into()];
        assert!(!mask_allows_kind(hidden_mask(&all_music_hidden), Kind::Music));
    }
}
