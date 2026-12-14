//! The sync state of one item, folded from what Windows publishes about a cloud file (issue 2198:
//! "Add syncing status icon/badge for files and folders").
//!
//! Two numbers describe an item, and both are readable without touching the file's content:
//!
//! * its attributes ([`crate::attrs`]): a placeholder whose content is not on this device
//!   (`OFFLINE`, `RECALL_ON_OPEN`, `RECALL_ON_DATA_ACCESS`), a Cloud Files item (`Entry::cloud`),
//!   and the user's "always keep on this device" ([`ATTR_PINNED`]);
//! * the sync engine's transfer status (`System.SyncTransferStatus`, the [`transfer`] flags): an
//!   upload or download waiting, a transfer running, a pause, an error.
//!
//! The list shows one badge per item, so this module folds them into one [`SyncState`] with a
//! fixed precedence: an error is never hidden by a running transfer, a running transfer is not
//! hidden by a queued one, and a transfer is more useful than the availability. [`SyncState::badge`]
//! then gives the picture and the tone the interface draws, so the mapping is decided (and tested)
//! here, not in the drawing code.

use crate::entry::Entry;

/// FILE_ATTRIBUTE_PINNED: the user asked for the content to stay on this device.
pub const ATTR_PINNED: u32 = 0x0008_0000;

/// `SYNC_TRANSFER_STATUS` (shobjidl_core.h): the value of the `System.SyncTransferStatus` property.
pub mod transfer {
    /// Local changes are waiting to go to the server.
    pub const NEEDS_UPLOAD: u32 = 0x1;
    /// The content is not here and is waiting to come from the server.
    pub const NEEDS_DOWNLOAD: u32 = 0x2;
    /// An upload or download is running now.
    pub const TRANSFERRING: u32 = 0x4;
    /// The running transfer is paused.
    pub const PAUSED: u32 = 0x8;
    /// The last transfer failed.
    pub const HAS_ERROR: u32 = 0x10;
    /// The engine is reading the item's metadata.
    pub const FETCHING_METADATA: u32 = 0x20;
    /// The user asked for the item to be refreshed.
    pub const USER_REQUESTED_REFRESH: u32 = 0x40;
    /// The last transfer ended with a warning.
    pub const HAS_WARNING: u32 = 0x80;
    /// The provider does not sync this item.
    pub const EXCLUDED: u32 = 0x100;
    /// The last transfer did not finish.
    pub const INCOMPLETE: u32 = 0x200;
    /// An empty folder is shown as a placeholder only.
    pub const PLACEHOLDER_IFEMPTY: u32 = 0x400;
}

/// The sync state of one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncState {
    /// Not a cloud item, and nothing transferring: no badge.
    None,
    /// Up to date: the content is on this device and nothing is pending.
    Synced,
    /// Kept on this device on purpose ("always keep on this device").
    Pinned,
    /// A Cloud Files item whose content is only in the cloud: opening it downloads it.
    OnlineOnly,
    /// The provider does not sync this item.
    Excluded,
    /// A transfer is queued, paused or did not finish.
    Pending,
    /// A transfer is running (or its metadata is being read).
    Syncing,
    /// The last sync failed, or ended with a warning.
    Error,
}

/// The picture of a badge, without a drawing library: the interface maps it to its icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BadgeIcon {
    Cloud,
    CloudDownload,
    Check,
    Pin,
    Sync,
    Alert,
    Slash,
}

/// What a badge's colour says: one the theme's accent, success, warning or danger colour answers,
/// or a quiet one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BadgeTone {
    Accent,
    Muted,
    Success,
    Warning,
    Danger,
}

/// The icon and tone of one item's badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyncBadge {
    pub icon: BadgeIcon,
    pub tone: BadgeTone,
}

impl SyncState {
    /// The badge to draw; `None` has no picture.
    pub fn badge(self) -> Option<SyncBadge> {
        use BadgeIcon as I;
        use BadgeTone as T;
        let (icon, tone) = match self {
            Self::None => return None,
            Self::Synced => (I::Check, T::Muted),
            Self::Pinned => (I::Pin, T::Success),
            Self::OnlineOnly => (I::Cloud, T::Accent),
            Self::Excluded => (I::Slash, T::Muted),
            Self::Pending => (I::CloudDownload, T::Warning),
            Self::Syncing => (I::Sync, T::Accent),
            Self::Error => (I::Alert, T::Danger),
        };
        Some(SyncBadge { icon, tone })
    }

    /// Whether the state is worth a compact badge beside the name (the Status column shows every
    /// state, the badge only what is not simply available or absent).
    pub fn is_compact(self) -> bool {
        !matches!(self, Self::None | Self::Synced)
    }

    /// The order the Status column sorts by, the same as before the badge had more states: what is
    /// only in the cloud first, what is here next, what is kept here on purpose last; anything
    /// moving or needing attention goes with the cloud-only ones.
    pub fn rank(self) -> u8 {
        match self {
            Self::Error | Self::Syncing | Self::Pending | Self::OnlineOnly => 0,
            Self::Excluded | Self::Synced | Self::None => 1,
            Self::Pinned => 2,
        }
    }
}

/// The state the transfer status alone gives: an error first, then a running transfer, then a
/// queued or paused one, then an excluded item.
pub fn transfer_state(flags: u32) -> SyncState {
    if flags & (transfer::HAS_ERROR | transfer::HAS_WARNING) != 0 {
        SyncState::Error
    } else if flags & (transfer::TRANSFERRING | transfer::FETCHING_METADATA | transfer::USER_REQUESTED_REFRESH) != 0 {
        SyncState::Syncing
    } else if flags & (transfer::NEEDS_UPLOAD | transfer::NEEDS_DOWNLOAD | transfer::PAUSED | transfer::INCOMPLETE) != 0 {
        SyncState::Pending
    } else if flags & transfer::EXCLUDED != 0 {
        SyncState::Excluded
    } else {
        SyncState::None
    }
}

/// The availability of an entry's content, from its attributes alone.
pub fn availability(e: &Entry) -> SyncState {
    if e.is_cloud_placeholder() {
        SyncState::OnlineOnly
    } else if e.attrs & ATTR_PINNED != 0 {
        SyncState::Pinned
    } else if e.cloud {
        SyncState::Synced
    } else {
        SyncState::None
    }
}

/// The one state of an entry: the transfer if it has one, else its availability.
pub fn state(e: &Entry, transfer_flags: u32) -> SyncState {
    match transfer_state(transfer_flags) {
        SyncState::None => availability(e),
        s => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Entry, EntryKind, attrs};

    fn file(name: &str, attributes: u32) -> Entry {
        Entry::new(name, EntryKind::File, 1, 1, 1, attributes)
    }

    fn cloud(attributes: u32) -> Entry {
        let mut e = file("a", attributes);
        e.cloud = true;
        e
    }

    #[test]
    fn the_placeholder_states_keep_the_status_columns_order() {
        // (the three cases the column had before the badge: online-only, available, always here)
        assert_eq!(availability(&cloud(attrs::OFFLINE)), SyncState::OnlineOnly);
        assert_eq!(availability(&cloud(attrs::RECALL_ON_DATA_ACCESS)), SyncState::OnlineOnly);
        assert_eq!(availability(&cloud(attrs::ARCHIVE)), SyncState::Synced);
        assert_eq!(availability(&cloud(attrs::ARCHIVE | ATTR_PINNED)), SyncState::Pinned);
        // a placeholder that is also pinned is still only online: the content is not here
        assert_eq!(availability(&cloud(attrs::OFFLINE | ATTR_PINNED)), SyncState::OnlineOnly);
        // a sync folder marked only by its Cloud Files tag (no attribute of its own)
        assert_eq!(availability(&cloud(0)), SyncState::Synced);
        assert_eq!(availability(&file("plain", attrs::ARCHIVE)), SyncState::None);
        assert_eq!(SyncState::OnlineOnly.rank(), 0);
        assert_eq!(SyncState::Synced.rank(), 1);
        assert_eq!(SyncState::Pinned.rank(), 2);
    }

    #[test]
    fn no_transfer_flags_is_no_transfer_state() {
        assert_eq!(transfer_state(0), SyncState::None);
    }

    #[test]
    fn upload_download_paused_and_incomplete_are_pending() {
        for f in [transfer::NEEDS_UPLOAD, transfer::NEEDS_DOWNLOAD, transfer::PAUSED, transfer::INCOMPLETE] {
            assert_eq!(transfer_state(f), SyncState::Pending, "{f:#x}");
        }
        assert_eq!(transfer_state(transfer::NEEDS_UPLOAD | transfer::NEEDS_DOWNLOAD), SyncState::Pending);
    }

    #[test]
    fn a_running_transfer_is_syncing_and_outranks_a_queued_one() {
        assert_eq!(transfer_state(transfer::TRANSFERRING), SyncState::Syncing);
        assert_eq!(transfer_state(transfer::FETCHING_METADATA), SyncState::Syncing);
        assert_eq!(transfer_state(transfer::USER_REQUESTED_REFRESH), SyncState::Syncing);
        assert_eq!(transfer_state(transfer::TRANSFERRING | transfer::NEEDS_UPLOAD), SyncState::Syncing);
        assert_eq!(transfer_state(transfer::FETCHING_METADATA | transfer::NEEDS_DOWNLOAD), SyncState::Syncing);
    }

    #[test]
    fn an_error_outranks_every_other_transfer_state() {
        assert_eq!(transfer_state(transfer::HAS_ERROR), SyncState::Error);
        assert_eq!(transfer_state(transfer::HAS_ERROR | transfer::TRANSFERRING | transfer::NEEDS_UPLOAD), SyncState::Error);
        assert_eq!(transfer_state(transfer::HAS_WARNING | transfer::TRANSFERRING), SyncState::Error);
        assert_eq!(transfer_state(transfer::HAS_ERROR | transfer::PAUSED | transfer::EXCLUDED), SyncState::Error);
    }

    #[test]
    fn an_excluded_item_is_marked_when_nothing_is_moving() {
        assert_eq!(transfer_state(transfer::EXCLUDED), SyncState::Excluded);
        assert_eq!(transfer_state(transfer::EXCLUDED | transfer::NEEDS_UPLOAD), SyncState::Pending);
        assert_eq!(transfer_state(transfer::EXCLUDED | transfer::PLACEHOLDER_IFEMPTY), SyncState::Excluded);
    }

    #[test]
    fn a_transfer_outranks_the_availability_and_an_excluded_one_does_not() {
        let online = cloud(attrs::OFFLINE);
        assert_eq!(state(&online, transfer::NEEDS_DOWNLOAD), SyncState::Pending);
        assert_eq!(state(&online, transfer::TRANSFERRING), SyncState::Syncing);
        assert_eq!(state(&online, transfer::HAS_ERROR), SyncState::Error);
        assert_eq!(state(&online, transfer::EXCLUDED), SyncState::Excluded);
        assert_eq!(state(&online, 0), SyncState::OnlineOnly);
        // an excluded item that is here is still excluded, not "synced"
        assert_eq!(state(&cloud(attrs::ARCHIVE), transfer::EXCLUDED), SyncState::Excluded);
        // a pinned item with a running transfer shows the transfer
        assert_eq!(state(&cloud(attrs::ARCHIVE | ATTR_PINNED), transfer::NEEDS_UPLOAD), SyncState::Pending);
    }

    #[test]
    fn every_state_has_the_badge_the_interface_expects() {
        use BadgeIcon as I;
        use BadgeTone as T;
        let badge = |s: SyncState| s.badge().map(|b| (b.icon, b.tone));
        assert_eq!(SyncState::None.badge(), None);
        assert_eq!(badge(SyncState::Synced), Some((I::Check, T::Muted)));
        assert_eq!(badge(SyncState::Pinned), Some((I::Pin, T::Success)));
        assert_eq!(badge(SyncState::OnlineOnly), Some((I::Cloud, T::Accent)));
        assert_eq!(badge(SyncState::Excluded), Some((I::Slash, T::Muted)));
        assert_eq!(badge(SyncState::Pending), Some((I::CloudDownload, T::Warning)));
        assert_eq!(badge(SyncState::Syncing), Some((I::Sync, T::Accent)));
        assert_eq!(badge(SyncState::Error), Some((I::Alert, T::Danger)));
        // the compact badge beside the name is only for what is not plain availability
        assert!(!SyncState::None.is_compact() && !SyncState::Synced.is_compact());
        for s in [SyncState::Pinned, SyncState::OnlineOnly, SyncState::Excluded, SyncState::Pending, SyncState::Syncing, SyncState::Error] {
            assert!(s.is_compact(), "{s:?}");
        }
    }
}
