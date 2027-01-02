//! Windows Explorer's preview pane for KDL, SDL and CentrMark: registers rustyfiles_preview.dll
//! per user (HKCU, no admin), and only when the setting is turned on. An install and the first
//! start register nothing.

use windows_registry::CURRENT_USER;

pub const CLASSES: &str = r"Software\Classes";
pub const DLL_NAME: &str = "rustyfiles_preview.dll";
/// Must match `rf_preview` / the DLL's class.
pub const CLSID: &str = "{A7C3E91B-4D52-4F08-9B6E-2C8F1D0A5E73}";
const PREVIEW_SHELLEX: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";
const EXTENSIONS: &[&str] = &[".kdl", ".sdl", ".sdlang", ".cmk", ".centrmark"];
const HANDLERS: &str = r"Software\Microsoft\Windows\CurrentVersion\PreviewHandlers";

fn server_key(classes_root: &str) -> String {
    format!(r"{classes_root}\CLSID\{CLSID}\InprocServer32")
}

fn registered(classes_root: &str) -> Option<String> {
    CURRENT_USER.open(server_key(classes_root)).and_then(|k| k.get_string("")).ok()
}

fn ours(path: &str) -> bool {
    path.to_lowercase().ends_with(DLL_NAME)
}

fn shellex_key(classes_root: &str, ext: &str) -> String {
    format!(r"{classes_root}\{ext}\shellex\{PREVIEW_SHELLEX}")
}

/// Explorer reads the live list from one key. A test uses a scratch list under its own classes root.
fn handlers_key(classes_root: &str) -> String {
    if classes_root == CLASSES {
        HANDLERS.to_string()
    } else {
        format!(r"{classes_root}\PreviewHandlers")
    }
}

/// Points the class and the five extensions at `dll`. An extension another program already previews is left alone.
pub fn enable(dll: &str, classes_root: &str) -> anyhow::Result<()> {
    anyhow::ensure!(std::path::Path::new(dll).exists(), "{dll} not found");
    let class = CURRENT_USER.create(format!(r"{classes_root}\CLSID\{CLSID}"))?;
    class.set_string("", "rustyfiles KDL, SDL and CentrMark preview")?;
    class.set_string("AppID", CLSID)?;
    let server = CURRENT_USER.create(server_key(classes_root))?;
    server.set_string("", dll)?;
    server.set_string("ThreadingModel", "Apartment")?;
    let app = CURRENT_USER.create(format!(r"{classes_root}\AppID\{CLSID}"))?;
    app.set_string("DllSurrogate", "")?;
    let handlers = CURRENT_USER.create(handlers_key(classes_root))?;
    handlers.set_string(CLSID, "rustyfiles KDL, SDL and CentrMark")?;
    for ext in EXTENSIONS {
        let key = shellex_key(classes_root, ext);
        let taken = CURRENT_USER.open(&key).ok().and_then(|k| k.get_string("").ok());
        if taken.as_deref().is_some_and(|v| !v.eq_ignore_ascii_case(CLSID) && !v.is_empty()) {
            continue;
        }
        CURRENT_USER.create(&key)?.set_string("", CLSID)?;
    }
    Ok(())
}

/// Removes our registrations. Another program's preview of the same extension stays.
pub fn disable(classes_root: &str) -> anyhow::Result<()> {
    if registered(classes_root).is_some_and(|p| ours(&p)) {
        let _ = CURRENT_USER.remove_tree(format!(r"{classes_root}\CLSID\{CLSID}"));
        let _ = CURRENT_USER.remove_tree(format!(r"{classes_root}\AppID\{CLSID}"));
    }
    if let Ok(handlers) = CURRENT_USER.open(handlers_key(classes_root)) {
        let _ = handlers.remove_value(CLSID);
    }
    for ext in EXTENSIONS {
        let key = shellex_key(classes_root, ext);
        let ours_here = CURRENT_USER.open(&key).ok().and_then(|k| k.get_string("").ok()).is_some_and(|v| v.eq_ignore_ascii_case(CLSID));
        if ours_here {
            let _ = CURRENT_USER.remove_tree(key);
        }
    }
    Ok(())
}

pub fn is_enabled(classes_root: &str) -> bool {
    registered(classes_root).is_some_and(|p| ours(&p))
}

pub fn any_ours(classes_root: &str) -> bool {
    is_enabled(classes_root)
}

/// While enabled, registers `dll` if the registration points anywhere else.
pub fn point_to(dll: &str, classes_root: &str) -> bool {
    is_enabled(classes_root) && registered(classes_root).is_none_or(|p| !p.eq_ignore_ascii_case(dll)) && enable(dll, classes_root).is_ok()
}

/// Removes a registration of ours whose DLL is gone, so Explorer's preview pane does not fail on these files.
pub fn drop_dangling(classes_root: &str) -> bool {
    let dangling = registered(classes_root).is_some_and(|p| ours(&p) && !std::path::Path::new(&p).exists());
    dangling && disable(classes_root).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_preview_enable_and_disable_stay_in_a_scratch_key() {
        let root = format!(r"Software\rustyfiles-preview-test-{}\Classes", std::process::id());
        let dir = std::env::temp_dir().join(format!("rf-preview-reg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dll = dir.join(DLL_NAME);
        std::fs::write(&dll, b"x").unwrap();
        let dll = dll.to_string_lossy().into_owned();
        assert!(!is_enabled(&root));
        enable(&dll, &root).unwrap();
        assert!(is_enabled(&root));
        assert_eq!(CURRENT_USER.open(server_key(&root)).unwrap().get_string("ThreadingModel").unwrap(), "Apartment");
        assert_eq!(CURRENT_USER.open(shellex_key(&root, ".kdl")).unwrap().get_string("").unwrap(), CLSID);
        // another program already shows .sdl: that registration stays
        CURRENT_USER.create(shellex_key(&root, ".sdl")).unwrap().set_string("", "{00000000-0000-0000-0000-000000000001}").unwrap();
        enable(&dll, &root).unwrap();
        assert_eq!(CURRENT_USER.open(shellex_key(&root, ".sdl")).unwrap().get_string("").unwrap(), "{00000000-0000-0000-0000-000000000001}");
        disable(&root).unwrap();
        assert!(!is_enabled(&root));
        assert_eq!(CURRENT_USER.open(shellex_key(&root, ".sdl")).unwrap().get_string("").unwrap(), "{00000000-0000-0000-0000-000000000001}");
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-preview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
