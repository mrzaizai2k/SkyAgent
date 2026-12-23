//! Reads the raw window and process lists for [`crate::apps`].

use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use freefall_client_core::protocol::AppState;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{HSTRING, PCWSTR};

use super::probe;
use crate::apps::{self, App};
use crate::winlist;

#[derive(Default)]
struct Notes {
    /// Which task the notes are about: a slow read for an older one is dropped.
    task: u64,
    reading: bool,
    seen: Vec<App>,
    /// File description by path: read from disk once.
    descriptions: HashMap<String, String>,
}

#[derive(Default)]
pub struct Watch(Arc<Mutex<Notes>>);

impl Watch {
    /// In the background: reading what programs call themselves touches the disk.
    pub fn remember(&self, fresh: bool) {
        let Ok(mut notes) = self.0.lock() else { return };
        if fresh {
            notes.task += 1;
            notes.seen.clear();
        } else if notes.reading {
            return;
        }
        notes.reading = true;
        let (task, mut known) = (notes.task, notes.descriptions.clone());
        drop(notes);
        let shared = self.0.clone();
        std::thread::spawn(move || {
            let now = open_apps(Some(&mut known));
            if let Ok(mut notes) = shared.lock()
                && notes.task == task
            {
                notes.reading = false;
                notes.descriptions = known;
                apps::remember(&mut notes.seen, now);
            }
        });
    }

    pub fn state(&self, name: &str) -> Option<AppState> {
        let now = open_apps(None);
        let running = processes()?;
        let notes = self.0.lock().ok()?;
        let front = probe::image_path(probe::pid_of(unsafe { GetForegroundWindow() })).unwrap_or_default();
        let front = front.rsplit('\\').next().unwrap_or_default().to_lowercase();
        Some(apps::state(name, &notes.seen, &now, &running, &front))
    }
}

/// Programs with a top-level window. Descriptions only when asked for.
fn open_apps(mut descriptions: Option<&mut HashMap<String, String>>) -> Vec<App> {
    let mut paths: HashMap<u32, Option<String>> = HashMap::new();
    let mut out: Vec<App> = Vec::new();
    for w in probe::raw_windows() {
        let (pid, _) = winlist::owner(&w);
        if pid == std::process::id() || winlist::is_shell_window(&w.class) {
            continue;
        }
        let Some(path) = paths.entry(pid).or_insert_with(|| probe::image_path(pid)) else {
            continue;
        };
        let exe = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
        let at = out.iter().position(|a| a.exe == exe).unwrap_or_else(|| {
            let description = match descriptions.as_deref_mut() {
                Some(known) => known.entry(path.clone()).or_insert_with(|| description(path)).clone(),
                None => String::new(),
            };
            out.push(App {
                exe,
                description,
                titles: Vec::new(),
            });
            out.len() - 1
        });
        // Open means on the screen or minimized; a tray app's window is hidden.
        let open = w.visible && !w.cloaked && !w.tool && (w.iconic || w.on_screen());
        let title = if open { probe::title(w.hwnd) } else { String::new() };
        if !title.trim().is_empty() {
            out[at].titles.push(title);
        }
    }
    out
}

/// File names of every running process, lowercase.
fn processes() -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    // SAFETY: the entry carries its own size and the snapshot is closed once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let name = &entry.szExeFile;
            let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            out.insert(String::from_utf16_lossy(&name[..len]).to_lowercase());
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    (!out.is_empty()).then_some(out)
}

/// The FileDescription in the program's version information, "" without one.
fn description(path: &str) -> String {
    let file = HSTRING::from(path);
    // SAFETY: `data` outlives every pointer VerQueryValueW hands out into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return String::new();
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(&file, None, size, data.as_mut_ptr() as *mut c_void).is_err() {
            return String::new();
        }
        let query = |block: &str| {
            let (mut p, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
            VerQueryValueW(
                data.as_ptr() as *const c_void,
                PCWSTR(HSTRING::from(block).as_ptr()),
                &mut p,
                &mut len,
            )
            .as_bool()
            .then_some((p, len as usize))
            .filter(|(p, len)| !p.is_null() && *len > 0)
        };
        // The first language it is written in: (language, code page).
        let Some((p, len)) = query("\\VarFileInfo\\Translation") else {
            return String::new();
        };
        if len < 4 {
            return String::new();
        }
        let pair = std::slice::from_raw_parts(p as *const u16, 2);
        let Some((p, len)) = query(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", pair[0], pair[1])) else {
            return String::new();
        };
        let text = std::slice::from_raw_parts(p as *const u16, len);
        String::from_utf16_lossy(text).trim_end_matches('\0').trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_pc_answers_about_its_own_programs() {
        assert!(processes().unwrap().contains("explorer.exe"));
        let root = std::env::var("SystemRoot").unwrap();
        assert!(!description(&format!("{root}\\explorer.exe")).is_empty());
        assert_eq!(description("C:\\no\\such.exe"), "");
        let watch = Watch::default();
        watch.remember(true);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while watch.0.lock().unwrap().reading && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = std::time::Instant::now();
        assert!(!watch.state("surely no such program").unwrap().known);
        println!("one answer took {:?}", t.elapsed());
    }
}
