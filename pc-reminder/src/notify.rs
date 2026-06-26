//! Reminder display: a Windows toast notification (bottom-right, non-blocking,
//! goes to the Action Center), falling back to a message box if the toast can't
//! be shown.

use windows::core::{HSTRING, PCWSTR};

// Our own AppUserModelID, registered (HKCU) with a display name so toasts are
// attributed to "PC リマインダー" instead of "Windows PowerShell".
const AUMID: &str = "matatabi072.PCReminder";
const APP_DISPLAY_NAME: &str = "PC リマインダー";

/// Show a reminder. Tries a toast first, falls back to a modal message box.
pub fn show_reminder(message: &str) {
    let body = if message.trim().is_empty() {
        "リマインダー"
    } else {
        message
    };
    ensure_registered();
    if show_toast(APP_DISPLAY_NAME, body).is_err() {
        show_messagebox(body);
    }
}

/// Register our AUMID's display name under HKCU so toasts show the app's name.
/// Idempotent and cheap, so we just (re)write it before each toast.
fn ensure_registered() {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let path = format!("Software\\Classes\\AppUserModelId\\{AUMID}");
    if let Ok((key, _)) = hkcu.create_subkey(&path) {
        let _ = key.set_value("DisplayName", &APP_DISPLAY_NAME);
    }
}

fn show_toast(title: &str, body: &str) -> windows::core::Result<()> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    // WinRT needs an initialized apartment on this thread; ignore "already
    // initialized" results.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    // duration="long" keeps a reminder on screen ~25s (more appropriate than the
    // default ~5s, and gives the user time to notice it).
    let xml = format!(
        "<toast duration=\"long\"><visual><binding template=\"ToastGeneric\">\
         <text>{}</text><text>{}</text></binding></visual></toast>",
        xml_escape(title),
        xml_escape(body),
    );

    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
    notifier.Show(&toast)?;
    // The toast is delivered out-of-process; if we exit immediately the broker
    // may drop it before it's shown. Stay alive briefly so it registers.
    std::thread::sleep(std::time::Duration::from_millis(700));
    Ok(())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn show_messagebox(message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_SYSTEMMODAL,
    };
    let title = wide("PC リマインダー");
    let body = wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_SYSTEMMODAL,
        );
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
