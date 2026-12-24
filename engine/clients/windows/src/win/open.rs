//! `open "Name"`: apps from the Start menu's own list, a few known folders,
//! named Settings pages and web links. Only names from these lists are ever
//! launched, or an existing local folder: never a file, a command or arguments.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW, BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, GetWindowRect, GetWindowThreadProcessId, IsIconic, SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
    SW_SHOWNORMAL,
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
    ("download", "shell:Downloads"),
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
    ("vivaldi", "vivaldi.exe"),
];

/// "browser" is no app's name: it is the browser the user has open. Without
/// this it went to the one app whose name ends in that word ("Opera Browser").
pub(super) fn means_browser(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    let name = ["the ", "my "].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(&name);
    matches!(name, "browser" | "web browser" | "internet browser" | "current browser" | "trình duyệt" | "trình duyệt web")
}

/// The browser window the user is in, or was in last, and its program.
/// Not a web app that was installed from a browser.
fn browser_in_use() -> Option<(HWND, String)> {
    app_windows().find_map(|w| {
        let pid = winlist::owner(&w).0;
        let path = probe::image_path(pid)?;
        let exe = path.rsplit('\\').next()?.to_lowercase();
        let h = probe::hwnd(w.hwnd);
        let known = BROWSERS.iter().any(|(_, e)| *e == exe) && !is_helper(w.hwnd);
        (known && !window_app_id(h, pid).to_lowercase().contains("_crx_")).then_some((h, path))
    })
}

/// The name of the browser in use, else of the default one.
pub(super) fn browser_name() -> Option<&'static str> {
    let exe = match browser_in_use() {
        Some((_, path)) => path.rsplit('\\').next()?.to_lowercase(),
        None => default_browser()?,
    };
    BROWSERS.iter().find(|(_, e)| *e == exe).map(|(n, _)| *n)
}

/// A web address that may be handed to a program as its only argument.
fn safe_address(url: &str) -> bool {
    !url.contains(['"', '\'', '\\', '<', '>', '`', ' ']) && !url.chars().any(char::is_control)
}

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
        // Some installers write the path with dots: `c:.users.me.capcut.exe`.
        let gap = if id.contains('\\') { '\\' } else { '.' };
        return id.strip_suffix(exe.as_str()).is_some_and(|path| path.is_empty() || path.ends_with(gap));
    }
    let stem = exe.trim_end_matches(".exe");
    let name = name.to_lowercase();
    name.replace(' ', "") == stem || (stem.len() >= 4 && name.rsplit(' ').next() == Some(stem))
}

/// The app id a window declares ("" when it declares none).
fn window_app_id(h: HWND, pid: u32) -> String {
    // SAFETY: read-only property query; COM is initialized on this thread.
    let own = unsafe {
        SHGetPropertyStoreForWindow::<IPropertyStore>(h)
            .and_then(|s| s.GetValue(&PKEY_AppUserModel_ID))
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    if own.is_empty() { probe::package_app_id(pid).unwrap_or_default() } else { own }
}

/// Open app windows, topmost first (minimized counts), ours aside.
fn app_windows() -> impl Iterator<Item = winlist::RawWindow> {
    probe::raw_windows().into_iter().filter(|w| {
        w.visible
            && !w.cloaked
            && !w.tool
            && !winlist::is_shell_window(&w.class)
            && w.pid != std::process::id()
            && !probe::title(w.hwnd).is_empty()
    })
}

/// The topmost app the user can see. Not Windows' own small helpers, which
/// have a title too ("PopupHost").
fn top_app() -> Option<winlist::RawWindow> {
    app_windows().find(|w| w.on_screen() && !is_helper(w.hwnd))
}

/// A window too small to work in, or Windows' own invisible popup holder: the
/// keyboard is lost there.
pub fn is_helper(raw: isize) -> bool {
    let mut r = RECT::default();
    // SAFETY: a plain read into a valid rect.
    let known = unsafe { GetWindowRect(probe::hwnd(raw), &mut r) }.is_ok();
    !known
        || r.right - r.left < 160
        || r.bottom - r.top < 100
        || probe::title(raw) == "PopupHost"
        || is_system_layer(&probe::window_class(raw))
}

/// Windows' own layers over the whole screen, such as dictation (Win + H) and
/// the emoji panel. A Store app's window is an ApplicationFrameWindow instead.
fn is_system_layer(class: &str) -> bool {
    class == "Windows.UI.Core.CoreWindow"
}

/// The window that gets the keyboard back when our bar lets go of it.
pub(super) fn behind_our_bar() -> Option<HWND> {
    top_app().map(|w| probe::hwnd(w.hwnd))
}

/// Before a task: when the keyboard is with the taskbar or a leftover window
/// with no name, give it to the topmost app, where the user is looking. The
/// desktop and an app's own menus keep it.
pub fn focus_an_app() {
    // SAFETY: read-only window queries.
    let (front, pid) = unsafe {
        let front = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(front, Some(&mut pid));
        (front, pid)
    };
    let raw = front.0 as isize;
    if app_windows().any(|w| w.hwnd == raw) || matches!(probe::window_class(raw).as_str(), "Progman" | "WorkerW") {
        return;
    }
    if let Some(top) = top_app()
        && winlist::owner(&top).0 != pid
    {
        bring_forward(probe::hwnd(top.hwnd));
    }
}

/// The open windows of one Start menu app, topmost first.
pub(super) fn windows_of(name: &str, id: &str) -> impl Iterator<Item = HWND> {
    app_windows().filter_map(move |w| {
        let h = probe::hwnd(w.hwnd);
        let pid = winlist::owner(&w).0;
        let exe = probe::image_path(pid).unwrap_or_default();
        let exe = exe.rsplit('\\').next().unwrap_or_default();
        is_window_of(name, id, &window_app_id(h, pid), exe).then_some(h)
    })
}

/// The windows of an app that is not in the Start menu but puts its name at
/// the end of its titles. None when more than one program does.
pub(super) fn windows_titled(name: &str) -> Vec<HWND> {
    let found: Vec<_> = app_windows().filter(|w| title_ends_with_app(&probe::title(w.hwnd), name)).collect();
    if found.iter().any(|w| w.pid != found[0].pid) {
        return Vec::new();
    }
    found.iter().map(|w| probe::hwnd(w.hwnd)).collect()
}

fn title_ends_with_app(title: &str, name: &str) -> bool {
    // Some titles end in spaces or invisible marks.
    let title = title.trim_end_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let name = name.trim().to_lowercase();
    // What comes before the name is a separator ("x - App", "x<tab>App"),
    // not a word and one plain space.
    name.chars().count() >= 3
        && title.strip_suffix(&name).is_some_and(|rest| {
            let gap = rest.len() - rest.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
            rest.is_empty() || (gap > 0 && !rest.ends_with(|c: char| c.is_alphanumeric()) && &rest[rest.len() - gap..] != " ")
        })
}

fn running(name: &str, id: &str) -> Option<HWND> {
    windows_of(name, id).next()
}

/// The Start menu app a `close` means: its name, or the end of it ("teams"
/// is "Microsoft Teams"). Stricter than `open`: never a guess from the start.
pub(super) fn app_to_close(name: &str) -> windows::core::Result<Option<(String, String)>> {
    let apps = apps()?;
    Ok(pick(&apps, name).filter(|(shown, _)| named(shown, name)).map(|(n, id)| (n.to_string(), id.to_string())))
}

fn named(shown: &str, name: &str) -> bool {
    let (shown, name) = (shown.to_lowercase(), name.trim().to_lowercase());
    shown == name || shown.ends_with(&format!(" {name}"))
}

/// The same for the bar, when the plain way did not work: true when a window
/// other than ours is in front.
pub fn give_to_top_app() -> bool {
    top_app().is_some_and(|w| bring_forward(probe::hwnd(w.hwnd)))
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
    if want.is_empty() || means_browser(want) {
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

struct Started {
    id: String,
    at: Instant,
    /// The windows that were open before it.
    before: HashSet<isize>,
}

/// The app started last. Held while one opens: one at a time.
static STARTED: Mutex<Option<Started>> = Mutex::new(None);

/// The app a task starts with: "open Telegram and say hi" gives "Telegram".
/// Browsers are left out, since the page to open is not known yet.
pub fn first_app(task: &str) -> Option<String> {
    first_named(task).filter(|name| !BROWSERS.iter().any(|(b, _)| *b == name.to_lowercase()))
}

fn first_named(task: &str) -> Option<String> {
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
    let page = [" on ", " in ", " with "].iter().any(|w| low.contains(w));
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

/// The app's own name, give or take a version or the word "browser".
fn same_app(shown: &str, name: &str) -> bool {
    let shown = shown.to_lowercase();
    let extra = |w: &str| w == "browser" || w.starts_with(|c: char| c.is_ascii_digit());
    let short: Vec<_> = shown.split_whitespace().filter(|w| !extra(w)).collect();
    named(&shown, name) || short.join(" ") == name.to_lowercase()
}

/// While the task is still being typed ("open Opera and "): start that app
/// behind the bar. Only an installed app of that name with no window yet.
/// True when one was started.
pub fn preload(typed: &str) -> bool {
    // The separator ends the text here; `first_named` trims it.
    let Some(name) = first_named(&format!("{typed}x")) else { return false };
    on_shell_thread(move || {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        let apps = apps().map_err(|e| e.to_string())?;
        let (shown, id) = pick(&apps, &name).filter(|(shown, _)| same_app(shown, &name)).ok_or("open_not_found")?;
        if running(shown, id).is_some() {
            return Err("already open".into());
        }
        let before = app_windows().map(|w| w.hwnd).collect();
        *started = Some(Started { id: id.to_string(), at: Instant::now(), before });
        let target = HSTRING::from(format!("shell:AppsFolder\\{id}"));
        // SAFETY: the target is an entry of the Start menu's own list.
        let code = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNOACTIVATE) };
        Ok(code.0 as isize > 32)
    })
    .unwrap_or(false)
}

/// Shows a window above the other apps and leaves the keyboard where it is.
fn raise_behind(h: HWND) {
    // SAFETY: plain window calls; neither one activates the window.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        let _ = SetWindowPos(h, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// The program that opens web links on this PC ("msedge.exe").
fn default_browser() -> Option<String> {
    let mut path = [0u16; 520];
    let mut len = path.len() as u32;
    // SAFETY: the buffer and its length belong together.
    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE, ASSOCSTR_EXECUTABLE, w!("https"), w!("open"), Some(windows::core::PWSTR(path.as_mut_ptr())), &mut len,
        )
    }
    .ok()
    .ok()?;
    let path = String::from_utf16_lossy(&path[..len.saturating_sub(1) as usize]).to_lowercase();
    path.rsplit('\\').next().map(str::to_string)
}

/// Names in the Start menu, short ones first: what a speech model may hear.
pub fn app_names() -> Vec<String> {
    let mut names = on_shell_thread(|| apps().map_err(|e| e.to_string())).unwrap_or_default();
    names.retain(|(n, id)| {
        let (n, id) = (n.to_lowercase(), id.to_lowercase());
        n.chars().count() <= 24
            && !["uninstall", "readme", "help", "documentation", "website", "setup"].iter().any(|w| n.contains(w))
            && !id.starts_with("http")
    });
    let mut names: Vec<String> = names.into_iter().map(|(n, _)| n).collect();
    names.sort_by_key(|n| (n.split_whitespace().count(), n.to_lowercase()));
    names.dedup();
    names
}

/// Opens an app, a web address or a folder while the user is still speaking:
/// in sight behind the bar, and the keyboard stays with the bar, or the rest
/// of the sentence would be typed into it. The window, once there is one.
/// The caller keeps other programs from taking the front (`hear`).
pub fn open_behind(name: &str) -> Result<Option<isize>, String> {
    let name = name.to_string();
    on_shell_thread(move || {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = None;
        let mut address = None;
        let mut browser = None;
        let (target, web) = if means_browser(&name) {
            if let Some((h, _)) = browser_in_use() {
                raise_behind(h);
                return Ok(Some(h.0 as isize));
            }
            (default_browser().ok_or("open_not_found")?, false)
        } else if let Some(r) = fixed(&name) {
            let (kind, target) = r?;
            let used = if kind == "url" && safe_address(&target) { browser_in_use() } else { None };
            if kind == "url" {
                browser = used.as_ref().and_then(|(_, p)| p.rsplit('\\').next().map(str::to_lowercase)).or_else(default_browser);
            }
            match used {
                Some((_, path)) => {
                    address = Some(HSTRING::from(target));
                    (path, true)
                }
                None => (target, kind == "url"),
            }
        } else {
            let apps = apps().map_err(|e| format!("open: app list: {e}"))?;
            let (shown, id) = pick(&apps, &name).filter(|(shown, _)| same_app(shown, &name)).ok_or("open_not_found")?;
            if let Some(h) = running(shown, id) {
                raise_behind(h);
                return Ok(Some(h.0 as isize));
            }
            app = Some(id.to_string());
            (format!("shell:AppsFolder\\{id}"), false)
        };
        let before: HashSet<isize> = app_windows().map(|w| w.hwnd).collect();
        *started = Some(Started { id: app.unwrap_or_default(), at: Instant::now(), before: before.clone() });
        drop(started);
        // SAFETY: the target is one of ours: a web address, a folder or an
        // entry of the Start menu's own list. The only argument is a checked web address.
        let arguments = address.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr()));
        let code = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), arguments, None, SW_SHOWNOACTIVATE) };
        if code.0 as isize <= 32 {
            return Err(format!("open: Windows could not open it (code {})", code.0 as isize));
        }
        let browser = browser.filter(|_| web);
        let at = Instant::now();
        while at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(40));
            // A new window, or a new tab in the browser that is open.
            let found = app_windows().find(|w| !before.contains(&w.hwnd) && !is_helper(w.hwnd)).or_else(|| {
                let exe = browser.as_deref().filter(|_| at.elapsed() > Duration::from_millis(250))?;
                app_windows().find(|w| {
                    probe::image_path(winlist::owner(w).0).is_some_and(|p| p.to_lowercase().ends_with(&format!("\\{exe}")))
                })
            });
            if let Some(w) = found {
                raise_behind(probe::hwnd(w.hwnd));
                return Ok(Some(w.hwnd));
            }
        }
        Ok(None)
    })
}

/// The window that came up since the last app was started, topmost first.
fn new_window(s: &Started) -> Option<HWND> {
    app_windows().find(|w| !s.before.contains(&w.hwnd)).map(|w| probe::hwnd(w.hwnd))
}

/// The preloaded app took the front while the user is typing.
pub fn preloaded_in_front() -> bool {
    let started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    let front = unsafe { GetForegroundWindow() };
    !front.0.is_null() && started.as_ref().is_some_and(|s| !s.before.contains(&(front.0 as isize)))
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
    } else if means_browser(name) {
        if let Some((h, _)) = browser_in_use()
            && (unsafe { GetForegroundWindow() } == h || bring_forward(h))
        {
            return Ok("app");
        }
        ("app", default_browser().ok_or("open_not_found")?)
    } else if let Some(r) = fixed(name) {
        let (kind, target) = r?;
        // A page opens in the browser the user is in.
        match browser_in_use().filter(|_| kind == "url" && safe_address(&target)) {
            Some((_, path)) => {
                address = Some(HSTRING::from(target));
                (kind, path)
            }
            None => (kind, target),
        }
    } else {
        let apps = apps().map_err(|e| format!("open: app list: {e}"))?;
        let new = wants_new(name).and_then(|n| pick(&apps, n));
        let (shown, id) = new.or_else(|| pick(&apps, name)).ok_or("open_not_found")?;
        if new.is_none() {
            // Started a moment ago (see `open_early`): its window is still
            // coming, so wait for it instead of starting the app twice.
            let recent = started.as_ref().is_some_and(|s| {
                let age = s.at.elapsed();
                s.id == id && (age < Duration::from_secs(8) || (age < Duration::from_secs(60) && new_window(s).is_some()))
            });
            let end = Instant::now() + Duration::from_millis(if recent { 3000 } else { 0 });
            loop {
                if let Some(h) = running(shown, id)
                    && (unsafe { GetForegroundWindow() } == h || bring_forward(h))
                {
                    return Ok("app");
                }
                // Its program may carry another name (a launcher): a window
                // that came up since then is the one.
                if let Some(h) = started.as_ref().filter(|_| recent).and_then(new_window)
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
        let before = app_windows().map(|w| w.hwnd).collect();
        *started = Some(Started { id: id.to_string(), at: Instant::now(), before });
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

/// `open`, but an app only by its real name, never the nearest one: the name
/// was heard, and a site or the planner may know it better.
pub fn open_named(name: &str) -> Result<&'static str, String> {
    let name = name.to_string();
    on_shell_thread(move || {
        if fixed(&name).is_none() && !means_browser(&name) {
            let apps = apps().map_err(|e| format!("open: app list: {e}"))?;
            pick(&apps, &name).filter(|(shown, _)| same_app(shown, &name)).ok_or("open_not_found")?;
        }
        launch(&name)
    })
}

pub fn open(name: &str) -> Result<&'static str, String> {
    let name = name.to_string();
    on_shell_thread(move || launch(&name))
}

/// Runs on its own thread: the shell wants a single-threaded apartment.
pub(super) fn on_shell_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    std::thread::spawn(move || {
        // SAFETY: paired with CoUninitialize on this same thread.
        let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let r = work();
        if ok {
            unsafe { CoUninitialize() };
        }
        r
    })
    .join()
    .map_err(|_| "the Windows shell call failed".to_string())?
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
        let opera = vec![("Opera Browser".to_string(), "o".to_string())];
        for name in ["browser", "the browser", "Browser", "trình duyệt"] {
            assert!(means_browser(name) && pick(&opera, name).is_none(), "{name}");
        }
        assert!(!means_browser("Opera Browser") && !means_browser("browser history"));
        assert_eq!(pick(&opera, "Opera"), Some(("Opera Browser", "o")));
        assert!(safe_address("https://www.google.com/search?q=a%20b") && !safe_address("https://x.com/ --flag"));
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
    fn dictation_is_not_an_app() {
        assert!(is_system_layer("Windows.UI.Core.CoreWindow"));
        for app in ["ApplicationFrameWindow", "Chrome_WidgetWin_1", "CabinetWClass", "Progman"] {
            assert!(!is_system_layer(app), "{app}");
        }
    }

    #[test]
    fn an_open_window_is_matched_to_its_app() {
        assert!(is_window_of("Microsoft Edge", "MSEdge", "MSEdge.UserData.Default", "msedge.exe"));
        assert!(!is_window_of("Microsoft Edge", "MSEdge", "MSEdge._crx_abc.UserData", "msedge.exe"));
        assert!(is_window_of("Zalo", "com.vng.zalo", "", "Zalo.exe"));
        assert!(is_window_of("Moonlight", "{6D80}\\Moonlight Game\\Moonlight.exe", "", "Moonlight.exe"));
        assert!(!is_window_of("Notepad", "Microsoft.WindowsNotepad!App", "", "zalo.exe"));
        let capcut = "c:.users.admin.appdata.local.capcut.apps.10.0.0.4298.capcut.exe";
        assert!(is_window_of("CapCut", capcut, "", "CapCut.exe"));
        assert!(!is_window_of("CapCut", capcut, "", "cut.exe") && !is_window_of("CapCut", capcut, "", "zalo.exe"));
        assert!(!is_window_of("B", "{6D80}\\a.b.exe", "", "b.exe"));
        assert!(title_ends_with_app("Tab 1 image.png - WPS Photos \u{200e}", "wps photos"));
        assert!(title_ends_with_app("Quy Nhon trip.png \tWPS Photos", "WPS Photos"));
        assert!(!title_ends_with_app("My WPS Photos", "WPS Photos"), "a page or a file, not the app");
        assert_eq!(first_named("open opera and x").as_deref(), Some("opera"));
        assert_eq!(first_named("open operax"), None, "the name is not finished yet");
        assert!(same_app("Opera Browser", "opera") && same_app("Blender 4.5", "Blender"));
        assert!(!same_app("Chrome Remote Desktop", "chrome"));
        let teams = "MSTeams_8wekyb3d8bbwe!MSTeams";
        assert!(is_window_of("Microsoft Teams", teams, teams, "ms-teams.exe"), "by its package");
        assert!(named("Microsoft Teams", "teams") && named("Zalo", " zalo"));
        assert!(!named("Microsoft Teams", "microsoft") && !named("Zalo", "facebook"));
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
        for name in ["Opera", "Blender", "CapCut", "Teams", "Edge", "Zalo", "Telegram", "Visual Studio Code", "Claude", "File Explorer", "Notepad"] {
            let found = pick(&apps, name).map(|(shown, id)| (shown, running(shown, id).is_some()));
            println!("{name}: {found:?}");
        }
    }

    /// Which browser "browser" means now; changes nothing.
    #[test]
    #[ignore = "prints what is open on this PC"]
    fn shows_the_browser_in_use() {
        println!("in use {:?}, name {:?}, default {:?}", browser_in_use().map(|b| b.1), browser_name(), default_browser());
    }

    /// Looks a folder up on this PC; opens nothing.
    #[test]
    #[ignore = "takes the keyboard from the taskbar"]
    fn an_app_gets_the_keyboard_back() {
        let front = || probe::window_class(unsafe { GetForegroundWindow() }.0 as isize);
        println!("before {:?} {:?}", front(), top_app().map(|w| (probe::title(w.hwnd), w.class, w.bounds)));
        focus_an_app();
        println!("after {:?}", front());
    }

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

/// Why the last step was refused as `stale_target`: kinds of windows and
/// sizes only, never a title. For SkyAgent's own log.
pub static WHY_STALE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub(super) fn note_stale(
    want: freefall_client_core::backend::Foreground,
    now: Option<freefall_client_core::backend::Foreground>,
    top: windows::Win32::Foundation::HWND,
) {
    let why = match now {
        None => "no app has the keyboard".to_string(),
        Some(n) if n.window != want.window => {
            format!("in front: {} instead of {}", probe::window_class(n.window), probe::window_class(want.window))
        }
        Some(n) if n.bounds != want.bounds => format!("the window moved: {:?} to {:?}", want.bounds, n.bounds),
        Some(_) => format!("covered by {}", probe::class_name(top)),
    };
    if let Ok(mut w) = WHY_STALE.lock() {
        *w = why;
    }
}
