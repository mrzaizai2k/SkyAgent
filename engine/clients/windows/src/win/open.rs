//! `open "Name"`: apps from the Start menu's own list, a few known folders,
//! named Settings pages and web links. Only names from these lists are ever
//! launched, or an existing local folder: never a file, a command or arguments.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::probe;
use crate::winlist;

const SETTINGS: &[(&str, &str)] = &[
    ("background", "personalization-background"),
    ("colors", "colors"),
    ("themes", "themes"),
    ("lock screen", "lockscreen"),
    ("taskbar", "taskbar"),
    ("personalization", "personalization"),
    ("display", "display"),
    ("night light", "nightlight"),
    ("sound", "sound"),
    ("notifications", "notifications"),
    ("power", "powersleep"),
    ("storage", "storagesense"),
    ("bluetooth", "bluetooth"),
    ("mouse", "mousetouchpad"),
    ("keyboard", "keyboard"),
    ("wifi", "network-wifi"),
    ("network", "network-status"),
    ("vpn", "network-vpn"),
    ("apps", "appsfeatures"),
    ("default apps", "defaultapps"),
    ("startup apps", "startupapps"),
    ("language", "regionlanguage"),
    ("date and time", "dateandtime"),
    ("windows update", "windowsupdate"),
    ("about", "about"),
];

const FOLDERS: &[(&str, &str)] = &[
    ("downloads", "shell:Downloads"),
    ("documents", "shell:Personal"),
    ("desktop", "shell:Desktop"),
    ("pictures", "shell:My Pictures"),
    ("music", "shell:My Music"),
    ("videos", "shell:My Video"),
];

/// An existing folder by its full path on a drive of this PC. Never a file, a
/// program, a network share or one of the shell's special folders.
fn local_folder(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let plain = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && &b[1..3] == b":\\"
        && !name[2..].contains(['/', ':', '*', '?', '"', '<', '>', '|'])
        && !name.contains("..")
        && !name.contains(".{")
        && !name.chars().any(char::is_control);
    if !plain {
        return None;
    }
    // SAFETY: a read-only query on a drive root.
    let kind = unsafe { GetDriveTypeW(&HSTRING::from(&name[..3])) };
    // Removable, fixed, optical or memory drives; a mapped share is remote (4).
    (matches!(kind, 2 | 3 | 5 | 6) && std::path::Path::new(name).is_dir()).then(|| name.to_string())
}

/// What a fixed name opens: (kind for `observed.open`, shell target).
fn fixed(name: &str) -> Option<Result<(&'static str, String), String>> {
    let lower = name.trim().to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(Ok(("url", name.trim().to_string())));
    }
    if let Some(page) = lower.strip_prefix("settings >") {
        let page = page.trim();
        return Some(match SETTINGS.iter().find(|(n, _)| *n == page) {
            Some((_, uri)) => Ok(("app", format!("ms-settings:{uri}"))),
            None => Err("open_not_found".into()),
        });
    }
    if lower.contains([':', '\\', '/']) {
        return Some(local_folder(name.trim()).map(|p| ("folder", p)).ok_or_else(|| "open_not_found".into()));
    }
    FOLDERS
        .iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, f)| Ok(("folder", f.to_string())))
}

const BROWSERS: &[(&str, &str)] = &[
    ("edge", "msedge.exe"),
    ("microsoft edge", "msedge.exe"),
    ("chrome", "chrome.exe"),
    ("google chrome", "chrome.exe"),
    ("firefox", "firefox.exe"),
    ("opera", "opera.exe"),
    ("brave", "brave.exe"),
];

/// `Edge https://example.com`: that browser's program and the address, which
/// is its only argument.
fn in_browser(name: &str) -> Option<(&'static str, &str)> {
    let (browser, url) = name.trim().rsplit_once(' ')?;
    let lower = url.to_lowercase();
    let web = lower.starts_with("https://") || lower.starts_with("http://");
    if !web || url.contains(['"', '\'', '\\', '<', '>', '`']) || url.chars().any(char::is_control) {
        return None;
    }
    let browser = browser.trim().to_lowercase();
    BROWSERS.iter().find(|(n, _)| *n == browser).map(|(_, exe)| (*exe, url))
}

/// `new Edge window` asks for another window of an app that is open.
fn wants_new(name: &str) -> Option<&str> {
    let name = name.trim();
    let rest = name.get(..4).filter(|p| p.eq_ignore_ascii_case("new ")).map(|_| &name[4..])?;
    let cut = rest.len().checked_sub(7).filter(|i| rest.is_char_boundary(*i));
    Some(match cut {
        Some(i) if rest[i..].eq_ignore_ascii_case(" window") => &rest[..i],
        _ => rest,
    })
}

/// A window belongs to the Start menu app `name` with app id `id`: by the
/// window's own app id, else by its program's file name.
fn is_window_of(name: &str, id: &str, window_id: &str, exe: &str) -> bool {
    let (id, window_id, exe) = (id.to_lowercase(), window_id.to_lowercase(), exe.to_lowercase());
    if window_id.contains("_crx_") && !id.contains("_crx_") {
        return false; // a web app installed from the browser is another app
    }
    if !window_id.is_empty() && (window_id == id || window_id.starts_with(&format!("{id}."))) {
        return true;
    }
    if exe.is_empty() {
        return false;
    }
    if id.ends_with(".exe") {
        return id.rsplit('\\').next() == Some(exe.as_str());
    }
    let stem = exe.trim_end_matches(".exe");
    let name = name.to_lowercase();
    name.replace(' ', "") == stem || (stem.len() >= 4 && name.rsplit(' ').next() == Some(stem))
}

/// The app id a window declares ("" when it declares none).
fn window_app_id(h: HWND) -> String {
    // SAFETY: read-only property query; COM is initialized on this thread.
    unsafe {
        SHGetPropertyStoreForWindow::<IPropertyStore>(h)
            .and_then(|s| s.GetValue(&PKEY_AppUserModel_ID))
            .map(|v| v.to_string())
            .unwrap_or_default()
    }
}

/// The app's topmost open window (minimized counts), ours aside.
fn running(name: &str, id: &str) -> Option<HWND> {
    probe::raw_windows().into_iter().find_map(|w| {
        let h = probe::hwnd(w.hwnd);
        if !w.visible || w.cloaked || w.tool || winlist::is_shell_window(&w.class) || w.pid == std::process::id() {
            return None;
        }
        if probe::title(w.hwnd).is_empty() {
            return None;
        }
        let exe = probe::image_path(winlist::owner(&w).0).unwrap_or_default();
        let exe = exe.rsplit('\\').next().unwrap_or_default().to_string();
        is_window_of(name, id, &window_app_id(h), &exe).then_some(h)
    })
}

/// Put a window in front. Windows refuses this to a background program, so it
/// is asked as part of the thread in front, then through minimize and restore.
fn bring_forward(h: HWND) -> bool {
    let front = || unsafe { GetForegroundWindow() } == h;
    // SAFETY: plain window calls; the thread inputs are detached again.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let me = GetCurrentThreadId();
        let other = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let joined = other != 0 && other != me && AttachThreadInput(me, other, true).as_bool();
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if joined {
            let _ = AttachThreadInput(me, other, false);
        }
        std::thread::sleep(Duration::from_millis(80));
        if !front() {
            let _ = ShowWindow(h, SW_MINIMIZE);
            let _ = ShowWindow(h, SW_RESTORE);
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    front()
}

/// The Start menu app a name means: exact, then as whole words at the end
/// ("chrome" is "Google Chrome"), then at the start.
fn pick<'a>(apps: &'a [(String, String)], name: &str) -> Option<(&'a str, &'a str)> {
    let want = name.trim().to_lowercase();
    let want = want.trim_end_matches(".exe");
    let skip = |n: &str, id: &str| {
        let id = id.to_lowercase();
        n.starts_with("uninstall")
            || n == "run"
            || id.starts_with("http")
            || [".txt", ".html", ".chm", ".url", ".zip", ".msi", ".bat", ".cmd", ".ps1"]
                .iter()
                .any(|e| id.ends_with(e))
    };
    let rank = |n: &str| match n {
        n if n == want => Some(0),
        n if n.ends_with(&format!(" {want}")) => Some(1),
        n if n.starts_with(&format!("{want} ")) => Some(2),
        _ => None,
    };
    if want.is_empty() {
        return None;
    }
    apps.iter()
        .filter_map(|(shown, id)| {
            let n = shown.to_lowercase();
            (!skip(&n, id)).then_some(())?;
            Some((rank(&n)?, n.len(), shown.as_str(), id.as_str()))
        })
        .min()
        .map(|(_, _, shown, id)| (shown, id))
}

fn apps() -> windows::core::Result<Vec<(String, String)>> {
    // SAFETY: COM is initialized on this thread; every string is freed once.
    unsafe {
        let text = |item: &IShellItem, kind: SIGDN| -> windows::core::Result<String> {
            let p = item.GetDisplayName(kind)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            Ok(s)
        };
        let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let mut got = 0;
            if items.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                return Ok(out);
            }
            if let Some(item) = &one[0]
                && let (Ok(n), Ok(id)) = (text(item, SIGDN_NORMALDISPLAY), text(item, SIGDN_PARENTRELATIVEPARSING))
            {
                out.push((n, id));
            }
        }
    }
}

/// The app started last, and when. Held while one opens: one at a time.
static STARTED: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// The app a task starts with: "open Telegram and say hi" gives "Telegram".
/// Browsers are left out, since the page to open is not known yet.
pub fn first_app(task: &str) -> Option<String> {
    let task = task.trim();
    let lower = task.to_lowercase();
    if lower.len() != task.len() {
        return None; // the cuts below are made at the same places
    }
    let start = ["open ", "mở "].iter().find(|p| lower.starts_with(**p))?.len();
    let end = [" and ", " then ", ", ", " rồi ", " và "].iter().filter_map(|w| lower[start..].find(w)).min()?;
    let name = task[start..start + end].trim();
    let words = name.split_whitespace().count();
    let low = name.to_lowercase();
    let page = BROWSERS.iter().any(|(b, _)| *b == low) || [" on ", " in ", " with "].iter().any(|w| low.contains(w));
    (1..=3).contains(&words).then_some(())?;
    (!page && fixed(name).is_none() && low != "file explorer").then(|| name.to_string())
}

/// Opens that app while the planner is still thinking. Only a Start menu app
/// with exactly that name; anything else is left to the planner.
pub fn open_early(task: &str) {
    if let Some(name) = first_app(task) {
        std::thread::spawn(move || open(&name));
    }
}

fn launch(name: &str) -> Result<&'static str, String> {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    let mut address = None;
    let (kind, target) = if let Some((exe, url)) = in_browser(name) {
        address = Some(HSTRING::from(url));
        ("url", exe.to_string())
    } else if let Some(r) = fixed(name) {
        r?
    } else {
        let apps = apps().map_err(|e| format!("open: app list: {e}"))?;
        let new = wants_new(name).and_then(|n| pick(&apps, n));
        let (shown, id) = new.or_else(|| pick(&apps, name)).ok_or("open_not_found")?;
        if new.is_none() {
            // Started a moment ago (see `open_early`): its window is still
            // coming, so wait for it instead of starting the app twice.
            let recent = started.as_ref().is_some_and(|(i, t)| i == id && t.elapsed() < Duration::from_secs(8));
            let end = Instant::now() + Duration::from_millis(if recent { 3000 } else { 0 });
            loop {
                if let Some(h) = running(shown, id)
                    && (unsafe { GetForegroundWindow() } == h || bring_forward(h))
                {
                    return Ok("app");
                }
                if Instant::now() >= end {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if recent {
                return Ok("app");
            }
        }
        *started = Some((id.to_string(), Instant::now()));
        ("app", format!("shell:AppsFolder\\{id}"))
    };
    let arguments = address.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr()));
    // SAFETY: the target is one of ours; the only argument is a checked web address.
    let before = unsafe { GetForegroundWindow() };
    let code = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), arguments, None, SW_SHOWNORMAL) };
    if code.0 as isize <= 32 {
        return Err(format!("open: Windows could not open it (code {})", code.0 as isize));
    }
    // Let the window come up, so the next picture shows it.
    let end = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < end && unsafe { GetForegroundWindow() } == before {
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(250));
    Ok(kind)
}

/// Runs on its own thread: the shell wants a single-threaded apartment.
pub fn open(name: &str) -> Result<&'static str, String> {
    let name = name.to_string();
    std::thread::spawn(move || {
        // SAFETY: paired with CoUninitialize on this same thread.
        let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let r = launch(&name);
        if ok {
            unsafe { CoUninitialize() };
        }
        r
    })
    .join()
    .map_err(|_| "open: failed".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_names_open() {
        assert_eq!(
            fixed("Settings > Background"),
            Some(Ok(("app", "ms-settings:personalization-background".into())))
        );
        for bad in ["Settings > nope", "C:\\Windows\\System32\\cmd.exe", "ms-settings:about", "shell:startup", "file:///c:/x"] {
            assert!(matches!(fixed(bad), Some(Err(_))), "{bad}");
        }
        let apps: Vec<(String, String)> = [
            ("Chrome Remote Desktop", "crx"),
            ("Google Chrome", "Chrome"),
            ("Uninstall Deskflow", "u"),
            ("Run", "r"),
            ("Zalo", "z"),
        ]
        .map(|(a, b)| (a.into(), b.into()))
        .to_vec();
        assert_eq!(pick(&apps, "chrome"), Some(("Google Chrome", "Chrome")));
        assert_eq!(pick(&apps, "Zalo"), Some(("Zalo", "z")));
        assert_eq!(pick(&apps, "Run"), None);
        assert_eq!(fixed("C:\\Windows"), Some(Ok(("folder", "C:\\Windows".into()))));
        for bad in ["C:\\Windows\\..", "\\\\pc\\share", "C:\\no such folder", "C:\\Windows\\explorer.exe", "C:"] {
            assert!(matches!(fixed(bad), Some(Err(_))), "{bad}");
        }
        assert_eq!(first_app("open Telegram and say hi to myself").as_deref(), Some("Telegram"));
        assert_eq!(first_app("mở Zalo rồi nhắn mẹ").as_deref(), Some("Zalo"));
        for no in ["open edge and search cats", "open Fsoft folder in D", "open messenger in facebook and say hi", "send hi"] {
            assert_eq!(first_app(no), None, "{no}");
        }
        assert_eq!(pick(&apps, "Uninstall Deskflow"), None);
    }

    #[test]
    fn an_open_window_is_matched_to_its_app() {
        assert!(is_window_of("Microsoft Edge", "MSEdge", "MSEdge.UserData.Default", "msedge.exe"));
        assert!(!is_window_of("Microsoft Edge", "MSEdge", "MSEdge._crx_abc.UserData", "msedge.exe"));
        assert!(is_window_of("Zalo", "com.vng.zalo", "", "Zalo.exe"));
        assert!(is_window_of("Moonlight", "{6D80}\\Moonlight Game\\Moonlight.exe", "", "Moonlight.exe"));
        assert!(!is_window_of("Notepad", "Microsoft.WindowsNotepad!App", "", "zalo.exe"));
        assert_eq!(wants_new("new Edge window"), Some("Edge"));
        assert_eq!(wants_new("Edge"), None);
        assert_eq!(in_browser("Edge https://www.facebook.com"), Some(("msedge.exe", "https://www.facebook.com")));
        assert_eq!(in_browser("cmd https://x.com"), None);
        assert_eq!(in_browser("Edge https://x.com/\"--flag"), None);
    }

    /// Reads which open windows belong to common apps; changes nothing.
    #[test]
    #[ignore = "prints what is open on this PC"]
    fn shows_running_apps() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let apps = apps().unwrap();
        for name in ["Edge", "Zalo", "Telegram", "Visual Studio Code", "Claude", "File Explorer", "Notepad"] {
            let found = pick(&apps, name).map(|(shown, id)| (shown, running(shown, id).is_some()));
            println!("{name}: {found:?}");
        }
    }

    /// Reads the real app list; opens nothing.
    #[test]
    fn finds_real_apps() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        assert!(pick(&apps().unwrap(), "Notepad").is_some());
    }
}
