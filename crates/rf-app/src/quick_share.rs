//! Optional Windows community package. Only call the file checks from a worker.
use std::path::Path;

pub(crate) const ID: &str = "rfquickshare";
pub(crate) const GLYPH: &[u8] = include_bytes!("../assets/quick-share.svg");
pub(crate) const SUPPORTED: bool = cfg!(all(windows, target_arch = "x86_64"));
const HELPER: &str = "rqs-headless.exe";

// The Dock and the store must agree on both files, including before replacing a working version.
pub(crate) fn complete(exe: &Path) -> bool {
    let present = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
    exe.file_name().is_some_and(|s| s == "rfquickshare.exe") && present(exe) && present(&exe.with_file_name(HELPER))
}

#[cfg(windows)]
pub(crate) fn available() -> bool {
    SUPPORTED && crate::addons::installed(ID).is_some()
}

/// The Dock and Files are separate processes. Serialize launch with update and removal
/// outside the versioned folder, even when migrating an old installation (rfquickshare #1).
pub(crate) fn with_package<T>(changing: bool, run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let root = crate::addons::root().ok_or("no folder for add-ons")?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(root.join(format!(".{ID}.lock"))).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    if changing && let Some(dir) = crate::addons::dir_of(ID) && dir.is_dir() && !rf_win::folder_procs::running_in(&dir).is_empty() {
        return Err(crate::t!("Önce aktarımları tamamlayın, almayı durdurun ve Quick Share uygulamasını kapatın.").into());
    }
    run()
}

/// Share the panel palette across launchers. An open island supplies its actual
/// tone, which may differ from the file manager on another monitor.
#[cfg(windows)]
pub(crate) fn panel_style(pal: crate::dock::look::Palette, accent: gpui::Hsla, ink: gpui::Hsla) -> String {
    use crate::glass_watch;
    let dark = pal.mix < 0.5;
    let colors = [
        glass_watch::dock_panel_fill(dark, true), glass_watch::dock_panel_fill(dark, false),
        pal.field_fill().hsla(), pal.hover_fill().hsla(), pal.pressed_fill().hsla(),
        pal.separator().hsla(), pal.text().hsla(), pal.text_secondary().hsla(), accent, ink,
    ].map(|c| u32::from(gpui::Rgba::from(c)));
    let style = serde_json::json!({
        "dark": dark, "colors": colors, "animate": crate::settings::animations(),
        "glass": crate::settings::glass_available() && !crate::dock::look::plain() && !crate::dock::look::popup_no_glass(),
    });
    style.to_string()
}

#[cfg(not(windows))]
pub(crate) fn launch(_: Option<([i32; 4], String)>) {}

/// No shell or command-line paths. Re-resolve the current version after the menu was built.
#[cfg(windows)]
pub(crate) fn launch(anchor: Option<([i32; 4], String)>) {
    let lang = crate::i18n::active().code();
    let theme = crate::settings::theme_override().code();
    let source = rf_win::window::rect_of(rf_win::window::foreground());
    let (bounds, style) = match anchor {
        Some((rect, style)) => (Some(rect), style),
        None => {
            use crate::{dock::look, theme::Palette};
            let dark = crate::settings::effective_dark();
            let colors = if look::follows_app_theme() { look::app_theme(dark) } else if dark { Palette::dark() } else { Palette::light() };
            (None, panel_style(look::Palette::of(dark), colors.accent, colors.accent_text))
        }
    };
    std::thread::spawn(move || {
        let result = with_package(false, || {
            let Some(exe) = crate::addons::program(ID).filter(|_| SUPPORTED) else { return Ok(()) };
            let mut cmd = std::process::Command::new(exe);
            cmd.args(["--theme", theme, "--lang", lang]);
            if let Some(path) = crate::addon_look::path() {
                cmd.env("RUSTYFILES_LOOK", path);
            }
            cmd.env("RFQUICKSHARE_DOCK_STYLE", style);
            if let Some([l, t, r, b]) = source {
                cmd.env("RFQUICKSHARE_SOURCE_POINT", format!("{},{}", l.midpoint(r), t.midpoint(b)));
            }
            if let Some(rect) = bounds {
                cmd.args(["--panel", "--anchor"]).args(rect.map(|x| x.to_string()));
            }
            cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            log::warn!("add-on {ID}: {e}");
        }
    });
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn only_a_complete_pair_offers_a_shortcut() {
        let d = std::env::temp_dir().join(format!("rf-pair-{}", std::process::id()));
        std::fs::create_dir(&d).unwrap();
        let exe = d.join("rfquickshare.exe");
        std::fs::write(&exe, [1]).unwrap();
        assert!(!complete(&exe));
        std::fs::write(d.join(HELPER), []).unwrap();
        assert!(!complete(&exe));
        std::fs::write(&exe, []).unwrap();
        std::fs::write(d.join(HELPER), [1]).unwrap();
        assert!(!complete(&exe));
        std::fs::write(&exe, [1]).unwrap();
        assert!(complete(&exe));
        assert!(!complete(&d.join(HELPER)));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Explicit local test only. Never operate on a real profile, or on an existing add-on.
    #[test]
    #[ignore = "requires a new temporary profile and the local Quick Share catalogue"]
    fn quick_share_store_cycle() {
        let profile = PathBuf::from(std::env::var_os("RUSTYFILES_CONFIG_DIR").unwrap());
        assert!(profile.is_absolute() && profile.file_name().unwrap().to_string_lossy().starts_with("rfqs-test-"));
        assert_eq!(super::super::addons::root().unwrap(), profile.join("addons"));
        assert!(!profile.join("addons").exists());
        assert!(Path::new(&std::env::var_os("RUSTYFILES_ADDONS_MANIFEST").unwrap()).is_file());
        use crate::addons;
        let catalog = addons::fetch_manifest().unwrap();
        let mut entries = catalog.addons.into_iter().filter(|i| i.id == ID);
        let mut info = entries.next().unwrap();
        assert!(entries.next().is_none());
        assert_eq!(info.maker(), addons::Maker::Community);
        assert!(info.experimental);
        assert!(!available());
        let install = |i: &addons::AddonInfo| addons::install(i, &|_, _| {}, &|| false);
        let initial = install(&info).unwrap();
        assert!(available());
        let path = addons::program(ID).unwrap();
        std::fs::rename(path.with_file_name(HELPER), path.with_file_name("missing")).unwrap();
        assert!(!available());
        std::fs::rename(path.with_file_name("missing"), path.with_file_name(HELPER)).unwrap();
        // The helper alone can still own an incoming transfer after the panel has closed.
        let mut helper = std::process::Command::new(path.with_file_name(HELPER))
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let change = || with_package(true, || Ok(()));
        assert!(change().is_err());
        assert!(helper.try_wait().unwrap().is_none());
        drop(helper.stdin.take());
        helper.wait().unwrap();
        assert!(change().is_ok());
        let mut bad = info.clone();
        bad.files.get_mut(addons::arch()).unwrap().sha256 = "bad".into();
        assert!(install(&bad).is_err());
        assert_eq!(addons::installed(ID), Some(initial));
        info.version = "999.1.0".into();
        install(&info).unwrap();
        assert!(available() && !path.exists());
        addons::remove(ID).unwrap();
        crate::addons_page::install_blocking(&info, true, &|_, _| {}, &|| false).unwrap();
        assert!(!available() && addons::installed(ID).is_none());
        install(&info).unwrap();
        assert!(available());
        addons::remove(ID).unwrap();
    }
}
