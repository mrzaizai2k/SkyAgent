#![cfg_attr(not(test), windows_subsystem = "windows")]
use freefall_client_core::{
    Client, ClientConfig, disclosure,
    protocol::{BrainEvent, Mode},
    safety::{EVENT_TAG, UserEvent, UserEventKind},
    transport::WsTransport,
};
use freefall_windows::win;
use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration as D, Instant},
};
use tauri::{Manager, WindowEvent, ipc::Channel};
mod services;
use services::Services;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GetForegroundWindow, GetWindow, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetForegroundWindow, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
};
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
type R<T> = Result<T, String>;
const BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";
/// Hidden from capture only during a task: it also hides the window from
/// screenshots and remote desktops, which looks like the app never opened.
fn hide_from_capture(hwnd: isize, hide: bool) -> R<()> {
    let affinity = if hide { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    if unsafe { SetWindowDisplayAffinity(hwnd as _, affinity) } == 0 {
        return Err(format!(
            "Cannot change SkyAgent's capture setting: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Give keyboard focus back to the window the user had in front, so keys the
/// agent sends never land in SkyAgent.
fn yield_focus(hwnd: isize) -> R<()> {
    let ours = |h| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        pid == std::process::id()
    };
    unsafe {
        if !ours(GetForegroundWindow()) {
            return Ok(());
        }
        let mut h = GetWindow(hwnd as _, GW_HWNDNEXT);
        while !h.is_null() {
            if IsWindowVisible(h) != 0
                && IsIconic(h) == 0
                && !ours(h)
                && !win::probe::is_cloaked(h as isize)
                && SetForegroundWindow(h) != 0
            {
                break;
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
        for _ in 0..20 {
            if !ours(GetForegroundWindow()) {
                return Ok(());
            }
            std::thread::sleep(D::from_millis(10));
        }
    }
    Err("Could not hand focus back to your window".into())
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
        pszWindowTitle: windows_sys::w!("SkyAgent · Drive"),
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
fn session(task: &str, drive: bool, token: String, notify: impl Fn(String) -> R<()>) -> R<()> {
    let mut cfg = ClientConfig::new(freefall_windows::CLIENT_NAME);
    win::init()?;
    let monitor = win::monitor::Monitor::start()?;
    if drive {
        notify("Driving".into())?;
        cfg.drive_consent = true;
        cfg.mode = Mode::Drive;
    }
    cfg.owner_token = Some(token);
    let ws = WsTransport::connect(BRAIN_URL, D::from_secs(4))?;
    let mut c = Client::new(cfg, ws, win::backends(None, false)?);
    c.set_user_monitor(Box::new(move || {
        guard(monitor.drain(), drive, STOP.load(SeqCst))
    }));
    run_task(c, task, notify)
}

fn run_task(mut c: Client<WsTransport>, task: &str, notify: impl Fn(String) -> R<()>) -> R<()> {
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
                return Err(format!("Confirmation required · denied: {}", r.summary));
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
fn readiness(services: tauri::State<'_, Services>) -> R<()> {
    services.token().map(|_| ())
}

struct WindowLayout {
    size: tauri::PhysicalSize<u32>,
    position: tauri::PhysicalPosition<i32>,
}

impl WindowLayout {
    fn save(window: &tauri::WebviewWindow) -> tauri::Result<Self> {
        Ok(Self {
            size: window.inner_size()?,
            position: window.outer_position()?,
        })
    }

    fn shrink(&self, window: &tauri::WebviewWindow) -> tauri::Result<()> {
        let monitor = window
            .current_monitor()?
            .ok_or(tauri::Error::WindowNotFound)?;
        let work = monitor.work_area();
        let scale = monitor.scale_factor();
        let edge = (14.0 * scale) as i32;
        window.set_decorations(false)?;
        window.set_size(tauri::LogicalSize::new(180.0, 52.0))?;
        let size = window.outer_size()?;
        window.set_position(tauri::PhysicalPosition::new(
            work.position.x + work.size.width as i32 - size.width as i32 - edge,
            work.position.y + edge,
        ))?;
        window.eval("document.body.classList.add('working')")
    }

    fn restore(self, window: &tauri::WebviewWindow) -> tauri::Result<()> {
        let ui = window.eval("document.body.classList.remove('working')");
        let decorations = window.set_decorations(true);
        let size = window.set_size(self.size);
        let position = window.set_position(self.position);
        ui.and(decorations).and(size).and(position)
    }
}

#[tauri::command]
async fn run(
    window: tauri::WebviewWindow,
    task: String,
    drive: bool,
    updates: Channel<String>,
    services: tauri::State<'_, Services>,
) -> R<()> {
    if task.trim().is_empty() || task.len() > 500 || task.chars().any(char::is_control) {
        return Err("Enter a single task".into());
    }
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if BUSY.swap(true, SeqCst) {
        return Err("Busy".into());
    }
    STOP.store(false, SeqCst);
    let result = async {
        let token = services.token()?;
        if drive {
            let consent_task = task.clone();
            if !tauri::async_runtime::spawn_blocking(move || consent(hwnd, &consent_task))
                .await
                .map_err(|e| e.to_string())?
            {
                return Err("Cancelled".into());
            }
        }
        if STOP.load(SeqCst) {
            return Err("Stopped".into());
        }
        let layout = WindowLayout::save(&window).map_err(|e| e.to_string())?;
        let ready = layout
            .shrink(&window)
            .map_err(|e| e.to_string())
            .and_then(|()| hide_from_capture(hwnd, true))
            .and_then(|()| yield_focus(hwnd));
        let result = match ready {
            Ok(()) => tauri::async_runtime::spawn_blocking(move || {
                session(&task, drive, token, |s| {
                    updates.send(s).map_err(|e| e.to_string())
                })
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|result| result),
            Err(e) => Err(e),
        };
        let restored = layout.restore(&window).map_err(|e| e.to_string());
        let shown = hide_from_capture(hwnd, false);
        result.and(restored).and(shown)
    }
    .await;
    BUSY.store(false, SeqCst);
    result
}
fn main() {
    tauri::Builder::default()
        // A second launch shows the open window instead of fighting for the ports.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                if !BUSY.load(SeqCst) {
                    let _ = window.center();
                }
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let local = std::path::PathBuf::from(
                std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?,
            );
            let local = local.join("SkyAgent");
            std::fs::create_dir_all(&local)?;
            app.manage(Services::start());
            let window =
                tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                    .data_directory(local.join("webview"))
                    .build()?;
            window.center()?;
            window.show()?;
            window.set_focus()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![run, stop, readiness])
        .on_window_event(|_, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if BUSY.load(SeqCst) {
                    stop();
                    api.prevent_close();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("SkyAgent")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<Services>().shutdown();
            }
        });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires local WSL services and signed-in Codex; sends only a fixture JPEG"]
    fn warm_dry_run_timings() {
        let started = Instant::now();
        let services = Services::start();
        let mut last_status = String::new();
        let token = loop {
            match services.token() {
                Ok(token) => break token,
                Err(e) => {
                    if e != last_status {
                        println!("{e}");
                        last_status.clone_from(&e);
                    }
                    assert!(started.elapsed() < D::from_secs(180), "{e}");
                    std::thread::sleep(D::from_millis(200));
                }
            }
        };
        println!("services ready: {:.3} s", started.elapsed().as_secs_f64());
        for run in 1..=2 {
            let start = Instant::now();
            let mut cfg = ClientConfig::new(freefall_windows::CLIENT_NAME);
            cfg.owner_token = Some(token.clone());
            cfg.mode = Mode::DryRun;
            let ws = WsTransport::connect(BRAIN_URL, D::from_secs(4)).unwrap();
            let (backends, handles) = freefall_client_core::fakes::backends(None);
            run_task(Client::new(cfg, ws, backends), "open Settings", |step| {
                println!("{step}");
                Ok(())
            })
            .unwrap();
            assert!(handles.posted.borrow().is_empty());
            println!(
                "open Settings dry-run {run}: {:.3} s",
                start.elapsed().as_secs_f64()
            );
        }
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
