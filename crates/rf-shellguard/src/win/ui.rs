//! The guard uses message boxes in the Windows display language (Turkish or English).

use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};
use windows::core::PCWSTR;

use super::wide;
use crate::machine::Message;
use crate::messages::{self, Lang};
use crate::sys::Ui;

pub struct RealUi;

fn lang() -> Lang {
    // SAFETY: a plain query. The primary language is the low 10 bits; Turkish is 0x1f.
    let id = unsafe { GetUserDefaultUILanguage() };
    if id & 0x3ff == 0x1f { Lang::Tr } else { Lang::En }
}

pub(super) fn ask_sign_out() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_YESNO};
    let text = wide(match lang() {
        Lang::En => "Windows Explorer stopped. Windows Settings may no longer open. Sign out and back in to finish switching to rustyfiles.\n\nSave your work first. Sign out now?\n\nIf you choose No, you can sign out later with Ctrl+Alt+Delete.",
        Lang::Tr => "Windows Gezgini durdu. Windows Ayarları artık açılmayabilir. rustyfiles'a geçişi tamamlamak için oturumu kapatıp yeniden açın.\n\nÖnce çalışmalarınızı kaydedin. Oturum şimdi kapatılsın mı?\n\nHayır'ı seçerseniz daha sonra Ctrl+Alt+Delete ile oturumu kapatabilirsiniz.",
    });
    let title = wide(messages::TITLE);
    // With Explorer gone the question can open behind Settings and there may be no taskbar to find it.
    // SAFETY: both strings live through the call. No is the default, and failure also means no.
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST) == IDYES
    }
}

pub(super) fn sign_out_failed() {
    let text = wide(match lang() {
        Lang::En => "Windows could not sign you out. Save your work, press Ctrl+Alt+Delete and choose Sign out.",
        Lang::Tr => "Windows oturumunuzu kapatamadı. Çalışmalarınızı kaydedin, Ctrl+Alt+Delete tuşlarına basın ve Oturumu kapat'ı seçin.",
    });
    let title = wide(messages::TITLE);
    // SAFETY: both strings live through the call.
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST);
    }
}

impl Ui for RealUi {
    fn message(&mut self, m: Message) {
        let body = messages::body(m, lang());
        if body.is_empty() {
            return;
        }
        let (text, title) = (wide(&body), wide(messages::TITLE));
        // SAFETY: both strings are NUL-terminated. Blocks until the user closes it.
        unsafe {
            MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
        }
    }
}
