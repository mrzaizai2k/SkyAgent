//! `open "Name"`: apps from the Start menu's own list, a few known folders,
//! named Settings pages and web links. Only names from these lists are ever
//! launched: never a path, a command or arguments.

use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, w};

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
        return Some(Err("open_not_found".into()));
    }
    FOLDERS
        .iter()
        .find(|(n, _)| *n == lower)
        .map(|(_, f)| Ok(("folder", f.to_string())))
}

/// The Start menu app a name means: exact, then as whole words at the end
/// ("chrome" is "Google Chrome"), then at the start.
fn pick<'a>(apps: &'a [(String, String)], name: &str) -> Option<&'a str> {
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
        .filter_map(|(n, id)| {
            let n = n.to_lowercase();
            (!skip(&n, id)).then_some(())?;
            Some((rank(&n)?, n.len(), id.as_str()))
        })
        .min()
        .map(|(_, _, id)| id)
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

fn launch(name: &str) -> Result<&'static str, String> {
    let (kind, target) = match fixed(name) {
        Some(r) => r?,
        None => {
            let apps = apps().map_err(|e| format!("open: app list: {e}"))?;
            let id = pick(&apps, name).ok_or("open_not_found")?;
            ("app", format!("shell:AppsFolder\\{id}"))
        }
    };
    // SAFETY: no arguments or directory are passed; the target is one of ours.
    let before = unsafe { GetForegroundWindow() };
    let code = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL) };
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
        assert_eq!(pick(&apps, "chrome"), Some("Chrome"));
        assert_eq!(pick(&apps, "Zalo"), Some("z"));
        assert_eq!(pick(&apps, "Run"), None);
        assert_eq!(pick(&apps, "Uninstall Deskflow"), None);
    }

    /// Reads the real app list; opens nothing.
    #[test]
    fn finds_real_apps() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        assert!(pick(&apps().unwrap(), "Notepad").is_some());
    }
}
