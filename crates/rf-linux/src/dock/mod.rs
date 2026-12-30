//! The Linux platform layer of the dock (`rf-app`'s dock UI calls `rf_win::dock`, which is this crate on Linux).
//!
//! Modules that hold no Windows calls are shared with `rf-win` through `#[path]`; the rest are Linux implementations or safe
//! stubs mirroring the Windows API.

pub mod clock;
#[path = "../../../rf-win/src/dock/dragkeys.rs"]
pub mod dragkeys;
#[path = "../../../rf-win/src/dock/fade.rs"]
pub mod fade;
pub mod fullscreen;
#[path = "../../../rf-win/src/dock/grow.rs"]
pub mod grow;
pub mod island;
pub mod model;
#[path = "../../../rf-win/src/dock/monitors.rs"]
pub mod monitors;
pub mod panel;
pub(crate) mod placement;
pub mod startapps;
pub mod startrecent;
pub mod startuser;
pub mod status_notifier;
pub mod system;
pub mod desktop;
#[path = "../../../rf-win/src/dock/thin.rs"]
pub mod thin;
#[path = "../../../rf-win/src/dock/tray_strip.rs"]
pub mod tray_strip;

pub mod attention;
#[path = "../../../rf-win/src/dock/badges.rs"]
pub mod badges;
pub mod launcher_counts;
pub mod band_backdrop;
#[path = "../../../rf-win/src/dock/calendar.rs"]
pub mod calendar;
mod calendar_locale;
pub mod corners;
pub mod covered;
pub mod gaps;
pub mod ghost;
#[path = "../../../rf-win/src/dock/iconwatch.rs"]
pub mod iconwatch;
#[path = "../../../rf-win/src/dock/lang_hint.rs"]
pub mod lang_hint;
pub mod launch;
pub mod power;
pub mod searchmark;
#[path = "../../../rf-win/src/dock/startdrag.rs"]
pub mod startdrag;
#[path = "../../../rf-win/src/dock/startpins.rs"]
pub mod startpins;
pub mod taskmgr;
pub mod toolbar;
pub mod toastpos;
#[path = "../../../rf-win/src/dock/triggers.rs"]
pub mod triggers;
#[path = "../../../rf-win/src/dock/winmove.rs"]
pub mod winmove;
#[path = "../../../rf-win/src/dock/winops.rs"]
pub mod winops;
pub mod x11;
pub mod x11_shape;
pub mod zoomwatch;

#[path = "../../../rf-win/src/dock/appmenu.rs"]
pub mod appmenu;
#[path = "../../../rf-win/src/dock/band.rs"]
pub mod band;
#[path = "../../../rf-win/src/dock/empty_spot.rs"]
pub mod empty_spot;
#[path = "../../../rf-win/src/dock/grow_panels.rs"]
pub mod grow_panels;
#[path = "../../../rf-win/src/dock/hover.rs"]
pub mod hover;
#[path = "../../../rf-win/src/dock/hit.rs"]
pub mod hit;
#[path = "../../../rf-win/src/dock/hyperisland.rs"]
pub mod hyperisland;
pub mod iconload;
pub mod icons;
pub mod identity;
#[path = "../../../rf-win/src/dock/icon_shadow.rs"]
pub mod icon_shadow;
#[path = "../../../rf-win/src/dock/iconpick.rs"]
pub mod iconpick;
#[path = "../../../rf-win/src/dock/layout.rs"]
pub mod layout;
#[path = "../../../rf-win/src/dock/linkicon.rs"]
pub mod linkicon;
#[path = "../../../rf-win/src/dock/magnify.rs"]
pub mod magnify;
#[path = "../../../rf-win/src/dock/ownpins.rs"]
pub mod ownpins;
#[path = "../../../rf-win/src/dock/pinorder.rs"]
pub mod pinorder;
#[path = "../../../rf-win/src/dock/preview.rs"]
pub mod preview;
pub mod pins;
#[path = "../../../rf-win/src/dock/recents.rs"]
pub mod recents;
#[path = "../../../rf-win/src/dock/resample.rs"]
pub mod resample;
#[path = "../../../rf-win/src/dock/size.rs"]
pub mod size;
#[path = "../../../rf-win/src/dock/size_live.rs"]
pub mod size_live;
#[path = "../../../rf-win/src/dock/spring.rs"]
pub mod spring;
#[path = "../../../rf-win/src/dock/startkeys.rs"]
pub mod startkeys;
#[path = "../../../rf-win/src/dock/startlist.rs"]
pub mod startlist;
#[path = "../../../rf-win/src/dock/startpage.rs"]
pub mod startpage;
#[path = "../../../rf-win/src/dock/startpane.rs"]
pub mod startpane;
#[path = "../../../rf-win/src/dock/status_order.rs"]
pub mod status_order;
#[path = "../../../rf-win/src/dock/tray_order.rs"]
pub mod tray_order;
#[path = "../../../rf-win/src/dock/tray_tip.rs"]
pub mod tray_tip;

pub use layout::{Islands, Rect, Widths};
pub use model::{ClickAction, DockApp, DockItem, HiddenPlaces, IconMiddleClick, IconSource, Launch, PinnedApp, Place};
pub use system::{DockSystem, MonitorInfo, SystemEvent, primary_monitor};

/// The window in front as the Linux task list last saw it (0 when none).
pub fn foreground_root() -> isize {
    crate::tasklist::foreground_window()
}

/// Wayland and X11 already report the active top-level window. There is
/// no separate Windows owner handle to resolve for a dock click (#3446).
pub fn foreground_among(_windows: &[isize]) -> isize {
    foreground_root()
}
