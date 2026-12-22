#![windows_subsystem = "windows"]
use freefall_client_core::{
    Client, ClientConfig, disclosure, owner,
    protocol::{BrainEvent, Mode},
    safety::{EVENT_TAG, UserEvent, UserEventKind},
    transport::WsTransport,
};
use freefall_windows::win;
use std::{
    net::TcpStream,
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration as D, Instant},
};
use tauri::{WindowEvent, ipc::Channel};
use windows_sys::Win32::UI::Controls::*;
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
type R<T> = Result<T, String>;
struct Brain(Child);
impl Drop for Brain {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}
fn port(n: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], n).into(), D::from_millis(120)).is_ok()
}
fn launch(token: &str) -> R<Brain> {
    if !port(8766) {
        return Err("Dexter not reachable".into());
    }
    if port(8765) {
        return Err("Port 8765 already occupied".into());
    }
    let mut b = Brain(
        Command::new("wsl.exe")
            .creation_flags(0x08000000)
            .args([
                "-d",
                "Ubuntu-22.04",
                "--cd",
                "/home/mrzaizai2k/code_bao/SkyAgent",
                "--exec",
                "bash",
                "-c",
                &include_str!("../brain.sh").replace('\r', ""),
            ])
            .env("FREEFALL_OWNER_TOKEN", token)
            .env("WSLENV", "FREEFALL_OWNER_TOKEN/u")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?,
    );
    for _ in 0..80 {
        if STOP.load(SeqCst) || b.0.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        if port(8765) {
            return Ok(b);
        }
        std::thread::sleep(D::from_millis(100));
    }
    Err("Brain not running".into())
}
fn consent(hwnd: isize, task: &str) -> bool {
    let body: Vec<_> = format!(
        "Task: {task}\n\nFrames go to ChatGPT and local Dexter. Any manual input stops Drive."
    )
    .encode_utf16()
    .chain([0])
    .collect();
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: 101,
        pszButtonText: windows_sys::w!("Allow once"),
    }];
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as _,
        hwndParent: hwnd as _,
        pszWindowTitle: windows_sys::w!("SkyAgent • Drive"),
        pszMainInstruction: windows_sys::w!(
            "SkyAgent will control your mouse and keyboard on the whole screen"
        ),
        pszContent: body.as_ptr(),
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        nDefaultButton: 2,
        cButtons: 1,
        pButtons: buttons.as_ptr(),
        ..Default::default()
    };
    let mut answer = 0;
    unsafe {
        TaskDialogIndirect(
            &cfg,
            &mut answer,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
            && answer == 101
    }
}
fn guard(mut events: Vec<UserEvent>, drive: bool, stop: bool) -> Vec<UserEvent> {
    if stop || (drive && events.iter().any(|e| e.tag != EVENT_TAG)) {
        // Route cancellation through the core's kill switch, including inside batches.
        let esc = UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            t: 0.,
            tag: 0,
        };
        events.extend([esc, esc]);
    }
    events
}
fn session(task: &str, drive_window: Option<isize>, notify: impl Fn(String) -> R<()>) -> R<()> {
    let mut cfg = ClientConfig::new(freefall_windows::CLIENT_NAME);
    let drive = drive_window.is_some();
    if let Some(hwnd) = drive_window {
        if !consent(hwnd, task) {
            return Err("Cancelled".into());
        }
    }
    win::init()?;
    let monitor = win::monitor::Monitor::start()?;
    if drive {
        notify("Driving".into())?;
        let backup = Command::new("powershell.exe")
            .creation_flags(0x08000000)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("../snapshot.ps1"),
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if !backup.success() {
            return Err("Wallpaper backup failed".into());
        }
        cfg.drive_consent = true;
        cfg.mode = Mode::Drive;
    }
    let token = owner::random_hex()?;
    let _brain = launch(&token)?;
    cfg.owner_token = Some(token);
    let ws = WsTransport::connect("ws://127.0.0.1:8765/v1/session", D::from_secs(4))?;
    let mut c = Client::new(cfg, ws, win::backends(None, false)?);
    c.set_user_monitor(Box::new(move || {
        guard(monitor.drain(), drive, STOP.load(SeqCst))
    }));
    let created = c.start(D::from_secs(5))?;
    if disclosure::recipients(&created, &disclosure::env_base_url) != ["OpenAI"] {
        return Err("Unexpected screen recipient".into());
    }
    c.poll_user()?;
    if c.stopped() {
        return Err("Stopped".into());
    }
    if !c.capture_once()? {
        return Err("No frame".into());
    }
    c.send_text(task)?;
    let start = Instant::now();
    let mut frame = start;
    let mut last = c.now();
    let mut count = 0;
    let mut names = std::collections::HashMap::new();
    loop {
        c.poll_user()?;
        if c.stopped() {
            return Err("Stopped".into());
        }
        if start.elapsed() > D::from_secs(120) {
            return Err("Timed out".into());
        }
        let event = c.pump(D::from_millis(30))?;
        if c.stopped() {
            return Err("Stopped".into());
        }
        if let Some(BrainEvent::Commands(batch)) = &event {
            for cmd in &batch.cmds {
                names.insert(cmd.cmd_id.clone(), cmd.line.clone());
            }
        }
        for result in &c.results[count..] {
            let name = names.remove(&result.cmd_id).unwrap_or_default();
            notify(format!(
                "{:.3}|{} {}",
                (result.at - last).max(0.),
                if result.ok { "✓" } else { "×" },
                name
            ))?;
            last = result.at;
        }
        count = c.results.len();
        match event {
            Some(BrainEvent::TaskUpdated(t)) if t.state == "done" => return Ok(()),
            Some(BrainEvent::TaskUpdated(t)) if t.state == "stopped" => {
                return Err("Task stopped".into());
            }
            Some(BrainEvent::ConfirmRequest(r)) => {
                return Err(format!("Confirmation required • denied: {}", r.summary));
            }
            Some(BrainEvent::Error(e)) => return Err(e.message),
            _ => {}
        }
        if frame.elapsed() >= D::from_secs(1) {
            if !c.capture_once()? {
                return Err("Capture lost".into());
            }
            frame = Instant::now();
        }
    }
}
#[tauri::command]
fn stop() {
    STOP.store(true, SeqCst)
}
#[tauri::command]
async fn run(
    window: tauri::WebviewWindow,
    task: String,
    drive: bool,
    updates: Channel<String>,
) -> R<()> {
    if task.trim().is_empty() || task.len() > 500 || task.chars().any(char::is_control) {
        return Err("Enter a single task".into());
    }
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if BUSY.swap(true, SeqCst) {
        return Err("Busy".into());
    }
    STOP.store(false, SeqCst);
    let result = tauri::async_runtime::spawn_blocking(move || {
        session(&task, drive.then_some(hwnd), |s| {
            updates.send(s).map_err(|e| e.to_string())
        })
    })
    .await;
    BUSY.store(false, SeqCst);
    result.map_err(|e| e.to_string())?
}
fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![run, stop])
        .on_window_event(|_, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if BUSY.load(SeqCst) {
                    stop();
                    api.prevent_close();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("SkyAgent");
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Shares desktop with ChatGPT, requires WSL brain and Dexter"]
    fn dry_run() {
        session(
            "Press Windows key and I together once to open Settings, then finish immediately without waiting for a new frame",
            None,
            |s| {
                println!("{s}");
                Ok(())
            },
        )
        .unwrap()
    }
    #[test]
    fn takeover() {
        let e = UserEvent {
            kind: UserEventKind::MouseMove,
            t: 1.,
            tag: 0,
        };
        assert_eq!(guard(vec![e], true, false).len(), 3);
        assert_eq!(
            guard(
                vec![UserEvent {
                    tag: EVENT_TAG,
                    ..e
                }],
                true,
                false
            )
            .len(),
            1
        );
        assert_eq!(guard(vec![], false, true).len(), 2);
    }
}
