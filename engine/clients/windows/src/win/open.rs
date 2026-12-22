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

/// The folder a name most likely means, up to three levels under the folder it
/// was looked for in: every word has to match, allowing a small typo or a
/// word cut short ("fodler advance algo" is "Advanced Algorithm"). None when
/// nothing or more than one fits, or when the search takes too long to be sure.
fn near_folder(path: &str) -> Option<String> {
    let (parent, wanted) = path.trim_end_matches('\\').rsplit_once('\\')?;
    let parent = local_folder(&if parent.len() == 2 { format!("{parent}\\") } else { parent.to_string() })?;
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
    };
    let wanted: Vec<String> = words(wanted).into_iter().filter(|w| near_word("folder", w).is_none()).collect();
    if wanted.iter().map(|w| w.chars().count()).sum::<usize>() < 3 {
        return None;
    }
    let end = Instant::now() + Duration::from_millis(500);
    let mut level = vec![std::path::PathBuf::from(parent)];
    let mut fits: Vec<(usize, std::path::PathBuf)> = Vec::new();
    for _ in 0..3 {
        let mut next = Vec::new();
        for dir in level {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if Instant::now() >= end {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let skip = name.starts_with(['.', '$']) || name == "node_modules" || name == "System Volume Information";
                if skip || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                if let Some(cost) = name_cost(&wanted, &words(&name)) {
                    fits.push((cost, entry.path()));
                }
                next.push(entry.path());
            }
        }
        level = next;
    }
    let best = fits.iter().map(|(c, _)| *c).min()?;
    let mut top = fits.into_iter().filter(|(c, _)| *c == best).map(|(_, p)| p);
    let first = top.next()?;
    // A folder of the same name inside it is no second meaning.
    top.all(|p| p.starts_with(&first)).then_some(())?;
    local_folder(&first.to_string_lossy())
}

/// How far a folder's name is from the words asked for; None when a word is missing.
fn name_cost(wanted: &[String], have: &[String]) -> Option<usize> {
    let mut left: Vec<&String> = have.iter().collect();
    let mut cost = 0;
    for w in wanted {
        let (i, c) = left.iter().enumerate().filter_map(|(i, h)| Some((i, near_word(h, w)?))).min_by_key(|x| x.1)?;
        left.remove(i);
        cost += c;
    }
    Some(cost * 2 + left.len())
}

/// 0: the same word; 1: it is cut short; 2: a small typo.
fn near_word(have: &str, said: &str) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (have.chars().collect(), said.chars().collect());
    if a == b {
        return Some(0);
    }
    if b.len() >= 3 && a.starts_with(&b) {
        return Some(1);
    }
    let allowed = match b.len() {
        0..=3 => return None,
        4..=5 => 1,
        _ => 2,
    };
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut last = std::mem::replace(&mut row[0], i);
        for j in 1..=b.len() {
            let here = (last + usize::from(a[i - 1] != b[j - 1])).min(row[j] + 1).min(row[j - 1] + 1);
            last = std::mem::replace(&mut row[j], here);
        }
    }
    (row[b.len()] <= allowed).then_some(2)
}

/// `Windows dark mode` and `Windows light mode`: the two switches behind
/// Settings > Colors, for Windows itself and for apps.
fn theme(name: &str) -> Option<bool> {
    match name.trim().to_lowercase().as_str() {
        "windows light mode" => Some(true),
        "windows dark mode" => Some(false),
        _ => None,
    }
}

fn set_theme(light: bool) -> Result<(), String> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RegSetKeyValueW};
    use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
    let on = u32::from(light);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    // SAFETY: writes two numbers of this user's own settings, then tells the windows.
    unsafe {
        for value in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            RegSetKeyValueW(HKEY_CURRENT_USER, key, value, REG_DWORD.0, Some(&on as *const u32 as _), 4)
                .ok()
                .map_err(|e| format!("open: theme: {e}"))?;
        }
        let what: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
        SendMessageTimeoutW(
            HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(what.as_ptr() as isize), SMTO_ABORTIFHUNG, 100, None,
        );
    }
    Ok(())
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
        let found = local_folder(name.trim()).or_else(|| near_folder(name.trim()));
        return Some(found.map(|p| ("folder", p)).ok_or_else(|| "open_not_found".into()));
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
    if let Some(light) = theme(name) {
        return set_theme(light).map(|_| "app");
    }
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
    fn a_folder_name_may_have_a_typo_or_be_cut_short() {
        let dir = std::env::temp_dir().join(format!("skyagent-near-{}", std::process::id()));
        for d in ["Study\\Advanced Algorithm", "Study\\Basic Algorithm", "Photos 2024", "Photos 2025"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let near = |name: &str| near_folder(&format!("{}\\{name}", dir.display()));
        let got = near("fodler advance algo").unwrap();
        assert!(got.ends_with("Study\\Advanced Algorithm"), "{got}");
        assert_eq!(near("algorithm"), None, "two fit");
        assert_eq!(near("photos"), None, "two fit");
        assert_eq!(near("invoices"), None);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(theme("Windows Dark Mode"), Some(false));
        assert_eq!(theme("dark mode"), None);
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

    /// Looks a folder up on this PC; opens nothing.
    #[test]
    #[ignore = "reads folder names on this PC"]
    fn finds_a_real_folder() {
        let name = std::env::var("SKYAGENT_FOLDER").unwrap();
        let t = Instant::now();
        println!("found {:?} in {} ms", near_folder(&name), t.elapsed().as_millis());
    }

    /// Reads the real app list; opens nothing.
    #[test]
    fn finds_real_apps() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        assert!(pick(&apps().unwrap(), "Notepad").is_some());
    }
}
