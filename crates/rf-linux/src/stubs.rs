//! Clean no-op / data-only Linux stubs for Windows-specific shell, registry, COM, and Explorer modules.
#![allow(dead_code, unused_variables)]

pub mod activate;

pub mod app_icon;

pub mod apps_direct;

pub mod appvolume;

pub mod bench;

pub mod cert;

pub mod compat;

pub mod ctxmenu;

pub mod default_fm;

pub mod desktop;

pub mod desktop_colour;

pub mod dialog_reg;

pub mod dnd;

pub mod dock;

pub mod engine_guard;

pub mod ethernet;

pub mod everything;

pub mod explorer_catch;

pub mod extpin;

pub mod folder_custom;

pub mod ftp;

pub mod glass;

pub mod hotkey;

pub mod indexer;

pub mod inputlang;

pub mod internet_shortcut;

pub mod journal;

pub mod jumplist;

pub mod jumplists;

pub mod keys;

pub mod libraries;

pub mod localized;

pub mod menu_theme;

pub mod mft;

pub mod nameindex;

pub mod neighbours;

pub mod netprobe;

pub mod network;

pub mod overlays;

pub mod pkgverbs;

pub mod press_activate;

pub mod preview_host;

pub mod propcols;

pub mod props;

pub mod recycle_settings;

pub mod removal;

pub mod scrollbars;

pub mod security;

pub mod sendto;

pub mod settingscat;

pub mod share;

pub mod shell_switch;

pub mod shell_window;

pub mod shellfolder;

pub mod shellhost;

pub mod shortcut;

pub mod signature;

pub mod snip;

pub mod sound;

pub mod startup;

pub mod statepipe;

pub mod stayup;

pub mod switcher;

pub mod syncroots;

pub mod sysparams;

pub mod sysstatus;
pub mod taskbar_autohide;
pub mod taskbar_hide;

pub mod taskbar_progress;

pub mod tasklist;
pub mod toasts;

pub mod tray;

pub mod tray_wire;
pub mod trayhost;

pub mod ui_watch;

pub mod usn;

pub mod vfiles;

pub mod weather;

pub mod weather_location;

pub mod winkey;
pub mod workfit;

pub mod wsearch;

pub mod package;

pub mod folder_procs;

pub mod holders;

pub mod duplicates;

pub mod convert;

pub mod convert_audio;

pub mod convert_documents;

pub mod convert_video;

pub mod thumb_disk;

pub mod embedded_thumb;

pub mod tr;

pub mod wt_profiles;

pub mod sftp;
pub mod autoplay;
pub mod cursor_blur;
pub mod ocr;
pub mod openwith;
pub mod picker_uia;
