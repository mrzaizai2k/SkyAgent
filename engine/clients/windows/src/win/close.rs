//! `close "Name"`: ask every window of one app to close, as its own X button
//! does. The app may keep running in the tray or ask to save; nothing is ever
//! ended by force. Only an app by its own name, in the Start menu or at the
//! end of its window title ("photo.png - WPS Photos"), never a page title.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

use super::open;

const CLOSING: Duration = Duration::from_millis(2500);

pub fn close(name: &str) -> Result<&'static str, String> {
    let name = if open::means_browser(name) { open::browser_name().ok_or("close_not_open")? } else { name }.to_string();
    open::on_shell_thread(move || {
        let app = open::app_to_close(&name).map_err(|e| format!("close: app list: {e}"))?;
        let open_now = || match &app {
            Some((shown, id)) => open::windows_of(shown, id).collect(),
            None => open::windows_titled(&name),
        };
        let windows = open_now();
        if windows.is_empty() && app.is_none() {
            return Err("close_not_found".into());
        }
        if windows.is_empty() {
            return Err("close_not_open".into());
        }
        for h in windows {
            // SAFETY: a plain message to a window; one that is gone is refused.
            unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|e| format!("close: {e}"))?;
        }
        let end = Instant::now() + CLOSING;
        while !open_now().is_empty() {
            if Instant::now() >= end {
                return Err("close_still_open".into()); // it may be asking to save
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok("closed")
    })
}
