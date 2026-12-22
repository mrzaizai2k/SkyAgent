#![cfg_attr(not(test), windows_subsystem = "windows")]
use freefall_client_core::{
    Client, ClientConfig, disclosure,
    protocol::{BrainEvent, Mode},
    safety::{EVENT_TAG, KillSwitch, UserEvent, UserEventKind},
    transport::WsTransport,
};
use freefall_windows::{win, winlist};
use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::{Duration as D, Instant},
};
use tauri::{
    Manager, WindowEvent,
    ipc::Channel,
    menu::{CheckMenuItem, MenuBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
mod services;
use services::Services;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IDCANCEL, IsIconic,
    HWND_TOPMOST, IsWindowVisible, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
type R<T> = Result<T, String>;
/// The brain has the same limit (brain.sh).
const TASK_LIMIT: D = D::from_secs(600);
const BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";
/// Hidden from capture only during a task: it also hides the window from
/// screenshots and remote desktops, which looks like the app never opened.
fn hide_from_capture(hwnd: isize, hide: bool) -> R<()> {
    let affinity = if hide {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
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
                // Always on top, so next in line: the taskbar and tool windows.
                && !winlist::is_taskbar(&win::probe::window_class(h as isize))
                && GetWindowLongW(h, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0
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

/// Asked once, before the first task; the answer is kept until turned off in
/// the tray menu.
fn full_control(hwnd: isize) -> R<bool> {
    let saved = data_dir()?.join("full-control");
    if saved.exists() {
        return Ok(true);
    }
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: 101,
        pszButtonText: windows_sys::w!("Turn on"),
    }];
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as _,
        hwndParent: hwnd as _,
        pszWindowTitle: windows_sys::w!("SkyAgent"),
        pszMainInstruction: windows_sys::w!("Let SkyAgent control this PC?"),
        pszContent: windows_sys::w!(
            "Tasks will use your mouse and keyboard and start as soon as you press Enter. While a task runs, pictures of your whole screen go to ChatGPT.\n\nRisky steps such as sending, deleting or paying still ask first. You can turn this off from the SkyAgent icon near the clock."
        ),
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        nDefaultButton: IDCANCEL,
        cButtons: 1,
        pButtons: buttons.as_ptr(),
        ..Default::default()
    };
    let mut answer = 0;
    let shown = unsafe {
        TaskDialogIndirect(
            &cfg,
            &mut answer,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0;
    if !shown || answer != 101 {
        return Ok(false);
    }
    std::fs::write(&saved, "on").map_err(|e| e.to_string())?;
    Ok(true)
}

fn data_dir() -> R<std::path::PathBuf> {
    let dir =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?)
            .join("SkyAgent");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Rules and skills, written by the brain (learned.py) and edited in Notepad.
fn learned_file() -> R<std::path::PathBuf> {
    Ok(data_dir()?.join("learned.txt"))
}

fn show_learned() -> R<()> {
    let path = learned_file()?;
    if !path.exists() {
        std::fs::write(
            &path,
            "# Nothing learned yet.\r\n# After a task, type for example:\r\n#   wrong, \"myself\" means Saved Messages in Telegram\r\n#   remember: always use the Edge that is open\r\n#   save this as \"morning report\"\r\n",
        )
        .map_err(|e| e.to_string())?;
    }
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// How long a risky step waits for an answer. No answer means no.
const ASK_MS: usize = 45_000;

unsafe extern "system" fn ask_timer(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    elapsed: usize,
    _: isize,
    _: isize,
) -> i32 {
    if msg == TDN_CREATED as u32 {
        unsafe { SetForegroundWindow(hwnd) };
    }
    if msg == TDN_TIMER as u32 && (elapsed >= ASK_MS || STOP.load(SeqCst)) {
        unsafe { SendMessageW(hwnd, TDM_CLICK_BUTTON as u32, IDCANCEL as usize, 0) };
    }
    0
}

/// Ask about one risky step, then give focus back to the window it is for.
fn allow_step(hwnd: isize, summary: &str) -> bool {
    let front = unsafe { GetForegroundWindow() };
    let body: Vec<_> = summary.encode_utf16().chain([0]).collect();
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: 101,
        pszButtonText: windows_sys::w!("Allow"),
    }];
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as _,
        hwndParent: hwnd as _,
        dwFlags: TDF_CALLBACK_TIMER,
        pszWindowTitle: windows_sys::w!("SkyAgent"),
        pszMainInstruction: windows_sys::w!("Allow this step?"),
        pszContent: body.as_ptr(),
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        nDefaultButton: IDCANCEL,
        pfCallback: Some(ask_timer),
        cButtons: 1,
        pButtons: buttons.as_ptr(),
        ..Default::default()
    };
    let mut answer = 0;
    let shown = unsafe {
        TaskDialogIndirect(
            &cfg,
            &mut answer,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0;
    if !shown || answer != 101 {
        return false;
    }
    // The step was planned for the window in front: anywhere else is a no.
    for _ in 0..30 {
        if unsafe { GetForegroundWindow() } == front {
            return true;
        }
        unsafe { SetForegroundWindow(front) };
        std::thread::sleep(D::from_millis(10));
    }
    false
}

/// What stops a task: the Stop button or Esc twice. The user's own mouse and
/// keyboard are left out, so they can keep using the PC meanwhile.
fn guard(events: Vec<UserEvent>, kill: &mut KillSwitch, stop: bool) -> Vec<UserEvent> {
    let escaped = events
        .iter()
        .filter(|e| e.tag != EVENT_TAG && e.kind == UserEventKind::KeyDown { escape: true })
        .fold(false, |hit, e| kill.on_escape(e.t) || hit);
    if stop || escaped {
        // Remembered, so a stop while a question is open is not lost.
        STOP.store(true, SeqCst);
        let esc = UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            t: 0.,
            tag: 0,
        };
        return vec![esc, esc];
    }
    Vec::new()
}

fn session(hwnd: isize, task: &str, token: String, notify: impl Fn(String) -> R<()>) -> R<()> {
    let mut cfg = ClientConfig::new(freefall_windows::CLIENT_NAME);
    win::init()?;
    let monitor = win::monitor::Monitor::start()?;
    cfg.drive_consent = true;
    cfg.mode = Mode::Drive;
    cfg.owner_token = Some(token);
    let ws = WsTransport::connect(BRAIN_URL, D::from_secs(4))?;
    let mut c = Client::new(cfg, ws, win::backends(None, false)?);
    let mut kill = KillSwitch::new();
    c.set_user_monitor(Box::new(move || {
        guard(monitor.drain(), &mut kill, STOP.load(SeqCst))
    }));
    c.set_confirmer(Box::new(move |summary| allow_step(hwnd, summary)));
    c.set_opener(Box::new(win::open::open));
    run_task(c, task, notify, || keep_on_top(hwnd))
}

/// The bar stays in sight during a task, above apps the task opened, without
/// taking the keyboard: Stop and the message box are always there.
fn keep_on_top(hwnd: isize) {
    unsafe {
        if IsWindowVisible(hwnd as _) == 0 {
            ShowWindow(hwnd as _, SW_SHOWNOACTIVATE);
        }
        SetWindowPos(hwnd as _, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn run_task(
    mut c: Client<WsTransport>,
    task: &str,
    notify: impl Fn(String) -> R<()>,
    on_top: impl Fn(),
) -> R<()> {
    let created = c.start(D::from_secs(5))?;
    // The screen goes only to the brain picked in the tray menu.
    let picked = if services::claude_picked() { "Anthropic" } else { "OpenAI" };
    if disclosure::recipients(&created, &disclosure::env_base_url) != [picked] {
        return Err("Unexpected screen recipient".into());
    }
    c.poll_user()?;
    if c.stopped() {
        return Err("Stopped".into());
    }
    c.enable_task_capture();
    if !c.capture_once()? {
        return Err("No frame".into());
    }
    c.send_text(task)?;
    let start = Instant::now();
    let mut last = c.now();
    let mut count = 0;
    let mut names = std::collections::HashMap::new();
    let mut why = String::new();
    let mut last_top = Instant::now();
    on_top();
    loop {
        c.poll_user()?;
        if c.stopped() {
            return Err("Stopped".into());
        }
        if last_top.elapsed() >= D::from_millis(700) {
            on_top();
            last_top = Instant::now();
        }
        for text in std::mem::take(&mut *ADDED.lock().map_err(|e| e.to_string())?) {
            c.add_text(&text)?;
        }
        if start.elapsed() > TASK_LIMIT {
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
            if let Some(error) = &result.error {
                why = format!("{name}: {error}");
            }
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
                return Err(if why.is_empty() {
                    "Stopped".into()
                } else {
                    format!("Stopped at {why}")
                });
            }
            // Refused (or no answer, or its window went away): the task ends.
            Some(BrainEvent::ConfirmRequest(r))
                if r.check_focus.is_none()
                    && c.log.last().is_some_and(|l| l.starts_with("confirm false")) =>
            {
                return Err(format!("Not allowed: {}", r.summary));
            }
            Some(BrainEvent::Label(l)) if matches!(l.label.as_str(), "Changing plan" | "Thinking harder") => {
                notify(format!("note|{}…", l.label))?
            }
            Some(BrainEvent::Say(s)) => notify(format!("say|{}", s.text))?,
            Some(BrainEvent::Error(e)) => return Err(e.message),
            _ => {}
        }
        c.tick_capture()?;
    }
}
#[tauri::command]
fn stop() {
    STOP.store(true, SeqCst)
}

/// Words typed in the bar while a task runs; the task loop sends them on.
static ADDED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[tauri::command]
fn add(window: tauri::WebviewWindow, text: String) -> R<()> {
    let text = text.trim();
    if text.is_empty() || text.len() > 500 || text.chars().any(char::is_control) {
        return Err("Enter a single message".into());
    }
    if !BUSY.load(SeqCst) {
        return Err("Nothing is running".into());
    }
    ADDED.lock().map_err(|e| e.to_string())?.push(text.to_string());
    // Give the keyboard back to the app the task works in.
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    yield_focus(hwnd)
}
#[tauri::command]
fn readiness(services: tauri::State<'_, Services>) -> R<()> {
    services.token().map(|_| ())
}

/// Top centre of the screen, where it covers the least.
fn place(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let monitor = window
        .current_monitor()?
        .or(window.primary_monitor()?)
        .ok_or(tauri::Error::WindowNotFound)?;
    let work = monitor.work_area();
    let size = window.outer_size()?;
    window.set_position(tauri::PhysicalPosition::new(
        work.position.x + (work.size.width as i32 - size.width as i32) / 2,
        work.position.y + (8.0 * monitor.scale_factor()) as i32,
    ))
}

fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = place(&window);
        let _ = window.show();
        let _ = window.set_focus();
    }
    if !BUSY.load(SeqCst)
        && let Some(services) = app.try_state::<Services>()
    {
        services.wake();
    }
}

/// Room under the bar for a message.
#[tauri::command]
fn expand(window: tauri::WebviewWindow, open: bool) -> R<()> {
    let height = if open { 116.0 } else { 52.0 };
    window
        .set_size(tauri::LogicalSize::new(460.0, height))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn hide(window: tauri::WebviewWindow) -> R<()> {
    window.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn drag(window: tauri::WebviewWindow) -> R<()> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
async fn run(
    window: tauri::WebviewWindow,
    task: String,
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
    if let Ok(mut added) = ADDED.lock() {
        added.clear();
    }
    let result = async {
        let token = services.token()?;
        if !tauri::async_runtime::spawn_blocking(move || full_control(hwnd))
            .await
            .map_err(|e| e.to_string())??
        {
            return Err("SkyAgent needs control of this PC to do tasks".into());
        }
        if STOP.load(SeqCst) {
            return Err("Stopped".into());
        }
        let ready = hide_from_capture(hwnd, true).and_then(|()| yield_focus(hwnd));
        let result = match ready {
            Ok(()) => tauri::async_runtime::spawn_blocking(move || {
                win::open::open_early(&task);
                session(hwnd, &task, token, |s| {
                    updates.send(s).map_err(|e| e.to_string())
                })
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|result| result),
            Err(e) => Err(e),
        };
        let shown = hide_from_capture(hwnd, false);
        let _ = place(&window);
        result.and(shown)
    }
    .await;
    BUSY.store(false, SeqCst);
    result
}
fn main() {
    tauri::Builder::default()
        // A second launch shows the running bar at once.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .setup(|app| {
            let local = data_dir()?;
            app.manage(Services::start());
            tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                .data_directory(local.join("webview"))
                .build()?;
            show(app.handle());
            let claude = services::claude_picked();
            let brains = [
                CheckMenuItem::with_id(app, "chatgpt", "Brain: ChatGPT", true, !claude, None::<&str>)?,
                CheckMenuItem::with_id(app, "claude", "Brain: Claude", true, claude, None::<&str>)?,
            ];
            let menu = MenuBuilder::new(app)
                .text("show", "Open SkyAgent")
                .text("learned", "What I learned")
                .separator()
                .item(&brains[0])
                .item(&brains[1])
                .separator()
                .text("off", "Turn off control of this PC")
                .separator()
                .text("quit", "Quit")
                .build()?;
            TrayIconBuilder::new()
                .icon(tauri::include_image!("icons/icon.png"))
                .tooltip("SkyAgent")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "show" => show(app),
                    "learned" => {
                        let _ = show_learned();
                    }
                    id @ ("chatgpt" | "claude") => {
                        let _ = services::pick_brain(id == "claude");
                        // Windows ticks a clicked item by itself: show what is saved.
                        let claude = services::claude_picked();
                        let _ = brains[0].set_checked(!claude);
                        let _ = brains[1].set_checked(claude);
                    }
                    "off" => {
                        stop();
                        if let Ok(dir) = data_dir() {
                            let _ = std::fs::remove_file(dir.join("full-control"));
                        }
                    }
                    "quit" => {
                        stop();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            run, stop, add, readiness, expand, hide, drag
        ])
        // Closing hides the bar and keeps it warm; Quit is in the tray menu.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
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
            let task = std::env::var("SKYAGENT_TASK").unwrap_or("open Settings".into());
            run_task(
                Client::new(cfg, ws, backends),
                &task,
                |step| {
                    println!("{step}");
                    Ok(())
                },
                || {},
            )
            .unwrap();
            assert!(handles.posted.borrow().is_empty());
            println!("dry-run {run}: {:.3} s", start.elapsed().as_secs_f64());
        }
    }
    #[test]
    fn only_stop_and_esc_twice_end_a_task() {
        let event = |kind, t| UserEvent { kind, t, tag: 0 };
        let esc = UserEventKind::KeyDown { escape: true };
        let mut kill = KillSwitch::new();
        let used = vec![
            event(UserEventKind::MouseMove, 1.),
            event(UserEventKind::MouseDown, 1.),
            event(UserEventKind::KeyDown { escape: false }, 1.),
            event(esc, 1.),
        ];
        assert!(guard(used, &mut kill, false).is_empty());
        assert_eq!(guard(vec![event(esc, 1.2)], &mut kill, false).len(), 2);
        assert_eq!(guard(vec![], &mut KillSwitch::new(), true).len(), 2);
    }
}
