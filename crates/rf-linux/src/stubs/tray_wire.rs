//! Linux stub for the notification-area wire format (rf-win::tray_wire).

use std::fmt;

/// First four bytes of every `dwData = 1` block.
pub const NOTIFY_SIGNATURE: u32 = 0x3475_3423;

/// `COPYDATASTRUCT.dwData` values shell32 uses toward the taskbar window.
pub const DW_APPBAR: usize = 0;
pub const DW_NOTIFY_ICON: usize = 1;
pub const DW_SERVICE_OBJECT: usize = 2;
pub const DW_ICON_RECT: usize = 3;

/// The class every tray sender looks for.
pub const TRAY_CLASS: &str = "Shell_TrayWnd";

/// A 32-bit handle from a block, widened for Win32.
pub fn sign_extend_handle(h: u32) -> isize {
    h as i32 as isize
}

/// The low 32 bits of a handle, the form that goes into a block.
pub fn narrow_handle(h: isize) -> u32 {
    h as u32
}

/// The icon versions a tray host serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum IconVersion {
    #[default]
    V0,
    V3,
    V4,
}

impl IconVersion {
    pub fn from_raw(v: u32) -> Option<IconVersion> {
        match v {
            0 => Some(IconVersion::V0),
            3 => Some(IconVersion::V3),
            4 => Some(IconVersion::V4),
            _ => None,
        }
    }

    pub fn raw(self) -> u32 {
        match self {
            IconVersion::V0 => 0,
            IconVersion::V3 => 3,
            IconVersion::V4 => 4,
        }
    }

    pub fn at_least_v3(self) -> bool {
        self >= IconVersion::V3
    }
}

/// A rectangle in screen coordinates (left, top, right, bottom), as in `RECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// A point in screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// A GUID in its in-memory form (Data1 little endian, Data2, Data3, then eight bytes), as it is in the blocks.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct WireGuid(pub [u8; 16]);

impl WireGuid {
    pub fn is_zero(&self) -> bool {
        self.0 == [0u8; 16]
    }

    pub fn from_parts(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> WireGuid {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&d1.to_le_bytes());
        b[4..6].copy_from_slice(&d2.to_le_bytes());
        b[6..8].copy_from_slice(&d3.to_le_bytes());
        b[8..16].copy_from_slice(&d4);
        WireGuid(b)
    }
}

impl fmt::Display for WireGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            u16::from_le_bytes([b[4], b[5]]),
            u16::from_le_bytes([b[6], b[7]]),
            b[8],
            b[9],
            b[10],
            b[11],
            b[12],
            b[13],
            b[14],
            b[15]
        )
    }
}

impl fmt::Debug for WireGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// How an icon is told apart from the others: by GUID when the sender gave one, else by window and id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKey {
    Guid(WireGuid),
    Wnd { hwnd: u32, uid: u32 },
}

/// Balloon notification kinds and icon flag bits.
pub mod notify {
    /// The kind of a balloon notification.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum BalloonKind {
        None,
        Info,
        Warning,
        Error,
        User,
        Other(u32),
    }
}

/// What a tray host sends to an icon's owner window on a host event.
pub mod click {
    use super::{IconVersion, Point};

    /// Message / notification numbers used as callback events.
    pub mod ev {
        pub const WM_MOUSEMOVE: u32 = 0x0200;
        pub const WM_LBUTTONDOWN: u32 = 0x0201;
        pub const WM_LBUTTONUP: u32 = 0x0202;
        pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
        pub const WM_RBUTTONDOWN: u32 = 0x0204;
        pub const WM_RBUTTONUP: u32 = 0x0205;
        pub const WM_MBUTTONDOWN: u32 = 0x0207;
        pub const WM_MBUTTONUP: u32 = 0x0208;
        pub const WM_MOUSEFIRST: u32 = 0x0200;
        pub const WM_MOUSELAST: u32 = 0x020E;
        pub const WM_CONTEXTMENU: u32 = 0x007B;
        pub const WM_USER: u32 = 0x0400;
        pub const NIN_SELECT: u32 = WM_USER;
        pub const NINF_KEY: u32 = 1;
        pub const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
        pub const NIN_BALLOONSHOW: u32 = WM_USER + 2;
        pub const NIN_BALLOONHIDE: u32 = WM_USER + 3;
        pub const NIN_BALLOONTIMEOUT: u32 = WM_USER + 4;
        pub const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
        pub const NIN_POPUPOPEN: u32 = WM_USER + 6;
        pub const NIN_POPUPCLOSE: u32 = WM_USER + 7;
    }

    /// Something that happened to an icon, from the host's side.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HostEvent {
        LeftClick,
        DoubleClick,
        RightClick,
        MiddleClick,
        HoverIn,
        HoverMove,
        HoverOut,
        KeyboardSelect,
        ContextMenuKey,
        BalloonShown,
        BalloonHidden,
        BalloonTimedOut,
        BalloonClicked,
    }

    /// The icon a message is for.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct IconRef {
        pub uid: u32,
        pub version: IconVersion,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct ClickOptions {
        pub rich_popups: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Callback {
        pub event: u32,
        pub wparam: usize,
        pub lparam: isize,
    }

    pub fn anchor_for(_ev: HostEvent, cursor: Point, icon_top_left: Point) -> Point {
        cursor
    }
}

/// The two ways the rectangle reply numbers might be packed.
pub mod rect {
    /// How `Shell_NotifyIconGetRect` replies are packed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RectPacking {
        Axes,
        Corners,
        OriginSize,
    }
}
