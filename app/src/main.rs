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
mod watch;
use services::Services;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetCursorPos, GetSystemMetrics, GetWindowRect, SM_SWAPBUTTON, SWP_NOZORDER, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IDCANCEL, IsIconic,
    LSFW_LOCK, LSFW_UNLOCK, LockSetForegroundWindow,
    HWND_TOPMOST, IsWindowVisible, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
type R<T> = Result<T, String>;
/// The brain has the same limit (brain.sh).
const TASK_LIMIT: D = D::from_secs(600);
const BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";
/// When the user last touched the text field during a task (ms since start).
static TYPED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn in_front() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
    pid == std::process::id()
}

/// The user's main mouse button is down.
fn pointer() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

fn button_down() -> bool {
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(button as i32) < 0
    }
}

fn typing_in_bar() -> bool {
    in_front() && TYPED.lock().is_ok_and(|t| t.is_some_and(|t| t.elapsed() < D::from_secs(6)))
}

/// The text field got a key or the keyboard (`on`), or was emptied.
#[tauri::command]
fn typing(on: bool) {
    if let Ok(mut t) = TYPED.lock() {
        *t = on.then(Instant::now);
    }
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
        // Stop taking the keyboard back first (`keep_keyboard`).
        if let Ok(mut keep) = KEEP.lock()
            && keep.is_some()
        {
            *keep = Some(Instant::now());
        }
        LockSetForegroundWindow(LSFW_UNLOCK);
        let gone = |ms: u64| {
            let end = Instant::now() + D::from_millis(ms);
            while ours(GetForegroundWindow()) {
                if Instant::now() >= end {
                    return false;
                }
                std::thread::sleep(D::from_millis(10));
            }
            true
        };
        let mut tried = 0;
        let mut h = GetWindow(hwnd as _, GW_HWNDNEXT);
        while !h.is_null() {
            if IsWindowVisible(h) != 0
                && IsIconic(h) == 0
                && !ours(h)
                && !win::probe::is_cloaked(h as isize)
                // Always on top, so next in line: the taskbar and tool windows.
                && !winlist::is_taskbar(&win::probe::window_class(h as isize))
                && !win::open::is_helper(h as isize)
                // The desktop is a tool window too, and last in line.
                && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0
                    || win::probe::window_class(h as isize) == "Progman")
                && SetForegroundWindow(h) != 0
            {
                // Some windows say yes and never take it: then the next one.
                if gone(200) {
                    return Ok(());
                }
                tried += 1;
                if tried == 4 {
                    break;
                }
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
        if gone(100) || win::open::give_to_top_app() {
            return Ok(());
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
            "Tasks will use your mouse and keyboard and start as soon as you press Enter. While a task runs, pictures of your whole screen go to the AI you picked, Claude or ChatGPT. Between tasks, it also gets a picture of your browser when the page has changed, so that commands run faster. Private windows are left out.\n\nSkyAgent can send messages and delete things without asking. It asks before steps it recognises as paying, uninstalling or using passwords, but can miss some.\n\nYou can turn this off from the SkyAgent icon near the clock."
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

fn session(hwnd: isize, task: &str, done: &[String], maybe: bool, token: String, notify: impl Fn(String) -> R<()>) -> R<()> {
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
    c.set_closer(Box::new(win::close::close));
    run_task(c, task, done, maybe, notify, hwnd)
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

/// The brain's list of phrases has this one (it keeps 120 letters of each).
fn in_list(rows: &str, text: &str) -> bool {
    let short = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect::<String>();
    serde_json::from_str::<Vec<serde_json::Value>>(rows)
        .is_ok_and(|rows| rows.iter().any(|r| r["t"].as_str().is_some_and(|t| short(t) == short(text))))
}

fn run_task(
    mut c: Client<WsTransport>,
    task: &str,
    done: &[String],
    maybe: bool,
    notify: impl Fn(String) -> R<()>,
    hwnd: isize,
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
    c.send_text_after(task, done, maybe)?;
    let start = Instant::now();
    let mut last = c.now();
    let mut count = 0;
    let mut names = std::collections::HashMap::new();
    let mut why = String::new();
    let mut last_top = Instant::now();
    keep_on_top(hwnd);
    let mut held_since: Option<Instant> = None;
    // Said during the task and not in the brain's list yet.
    let mut sent: Vec<String> = Vec::new();
    // A slow scroll goes on until the user touches the mouse or the keys.
    let mut glide: Option<(Instant, u64, Option<(i32, i32)>)> = None;
    loop {
        c.poll_user()?;
        if c.stopped() {
            return Err("Stopped".into());
        }
        if last_top.elapsed() >= D::from_millis(700) {
            keep_on_top(hwnd);
            last_top = Instant::now();
        }
        for text in std::mem::take(&mut *ADDED.lock().map_err(|e| e.to_string())?) {
            c.add_text(&text)?;
            sent.push(text);
        }
        if start.elapsed() > TASK_LIMIT {
            return Err("Timed out".into());
        }
        // The user is typing in the bar or dragging it: nothing is clicked or
        // typed until that is over, but the pictures go on.
        if (typing_in_bar() || DRAGGING.load(SeqCst) || (in_front() && button_down())) && held_since.get_or_insert_with(Instant::now).elapsed() < D::from_secs(20) {
            c.tick_capture()?;
            std::thread::sleep(D::from_millis(20));
            continue;
        }
        // A press on the bar has to be over first: giving the focus away in
        // the middle of it freezes the bar for seconds.
        if held_since.is_some() {
            std::thread::sleep(D::from_millis(150));
        }
        if held_since.take().is_some() || (in_front() && !typing_in_bar()) {
            let _ = yield_focus(hwnd);
        }
        if let Some((since, input, at)) = &mut glide {
            let now = pointer();
            if at.is_none() && since.elapsed() > D::from_millis(1500) {
                *at = Some(now); // the first step put it there
            }
            let moved = at.is_some_and(|a| (now.0 - a.0).abs() + (now.1 - a.1).abs() > 40);
            if moved || win::monitor::user_input_count() != *input {
                glide = None;
                c.add_text("stop scrolling")?;
            }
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
                if error == "stale_target"
                    && let Ok(reason) = win::open::WHY_STALE.lock()
                {
                    keep_line(&format!("click refused: {reason}"));
                }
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
            Some(BrainEvent::TaskUpdated(t)) if t.state == "done" => {
                // Said just as the task ended: the next task takes it.
                if let Ok(mut added) = ADDED.lock() {
                    added.splice(0..0, sent);
                }
                return Ok(());
            }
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
            // What the user said, phrase by phrase, and how far each one is.
            Some(BrainEvent::Label(l)) if l.label.starts_with("phrases ") => {
                let rows = &l.label["phrases ".len()..];
                sent.retain(|text| !in_list(rows, text));
                notify(format!("phrases|{rows}"))?
            }
            Some(BrainEvent::Label(l)) if l.label == "gliding" => {
                glide = Some((Instant::now(), win::monitor::user_input_count(), None));
            }
            Some(BrainEvent::Label(l)) if l.label == "glide over" => glide = None,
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
    typing(false);
    // Give the keyboard back to the app the task works in.
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    yield_focus(hwnd)
}
/// Said just as the task ended: not taken by it.
#[tauri::command]
fn leftover() -> Vec<String> {
    ADDED.lock().map(|mut a| std::mem::take(&mut *a)).unwrap_or_default()
}
#[tauri::command]
fn readiness(services: tauri::State<'_, Services>) -> R<()> {
    services.token().map(|_| ())
}

/// Where the user put the bar, else the top centre of the screen.
fn place(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    if let Some((x, y)) = saved_place()
        && let Ok(monitors) = window.available_monitors()
        && monitors.iter().any(|m| {
            let (p, s) = (m.position(), m.size());
            x >= p.x - 200 && x < p.x + s.width as i32 - 80 && y >= p.y && y < p.y + s.height as i32 - 40
        })
    {
        return window.set_position(tauri::PhysicalPosition::new(x, y));
    }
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

fn saved_place() -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(data_dir().ok()?.join("bar-place")).ok()?;
    let (x, y) = text.trim().split_once(' ')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if !window.is_visible().unwrap_or(false) {
            let _ = place(&window);
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
    if !BUSY.load(SeqCst)
        && let Some(services) = app.try_state::<Services>()
    {
        services.wake();
    }
}

/// Room under the bar for what was said and the answer.
#[tauri::command]
fn expand(window: tauri::WebviewWindow, height: f64) -> R<()> {
    window
        .set_size(tauri::LogicalSize::new(460.0, height.clamp(52.0, 240.0)))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn hide(window: tauri::WebviewWindow) -> R<()> {
    window.hide().map_err(|e| e.to_string())
}

/// The bar follows the pointer while the button is down. Windows' own move mode
/// is not used: during a task it can miss the button going up and then keeps
/// every later click, the agent's too.
#[tauri::command]
fn drag(window: tauri::WebviewWindow) -> R<()> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if DRAGGING.swap(true, SeqCst) {
        return Ok(());
    }
    std::thread::spawn(move || {
        let place = follow_pointer(hwnd as _);
        // The press gave the bar the keyboard, but nobody is typing.
        typing(false);
        DRAGGING.store(false, SeqCst);
        // It stays there, also after a restart.
        if let (Some((x, y)), Ok(dir)) = (place, data_dir()) {
            let _ = std::fs::write(dir.join("bar-place"), format!("{x} {y}"));
        }
    });
    Ok(())
}
static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Where the bar ended up; None when it never moved.
fn follow_pointer(hwnd: HWND) -> Option<(i32, i32)> {
    unsafe {
        let (mut from, mut bar) = (POINT { x: 0, y: 0 }, std::mem::zeroed::<RECT>());
        if GetCursorPos(&mut from) == 0 || GetWindowRect(hwnd, &mut bar) == 0 {
            return None;
        }
        let mut place = None;
        let start = Instant::now();
        while button_down() && start.elapsed() < D::from_secs(30) {
            let mut now = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut now) != 0 && (place.is_some() || (now.x, now.y) != (from.x, from.y)) {
                let to = (bar.left + now.x - from.x, bar.top + now.y - from.y);
                if place != Some(to) {
                    SetWindowPos(hwnd, std::ptr::null_mut(), to.0, to.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    place = Some(to);
                }
            }
            std::thread::sleep(D::from_millis(8));
        }
        place
    }
}

/// "open Opera and " is typed, the rest is not: Opera starts behind the bar.
/// The keyboard stays here: Windows keeps other windows from coming to the
/// front, and one that still does gives the keyboard straight back.
#[tauri::command]
async fn preload(window: tauri::WebviewWindow, text: String) -> R<()> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if BUSY.load(SeqCst) || !data_dir()?.join("full-control").exists() {
        return Ok(());
    }
    let _ = window.run_on_main_thread(|| unsafe {
        LockSetForegroundWindow(LSFW_LOCK);
    });
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let end = Instant::now() + D::from_secs(12);
        if win::open::preload(&text) {
            while Instant::now() < end && !BUSY.load(SeqCst) {
                if win::open::preloaded_in_front() && !BUSY.load(SeqCst) {
                    unsafe { SetForegroundWindow(hwnd as _) };
                }
                std::thread::sleep(D::from_millis(5));
            }
        }
        unsafe { LockSetForegroundWindow(LSFW_UNLOCK) };
    })
    .await;
    Ok(())
}

/// Sites by name, the same list the brain has.
fn sites() -> &'static serde_json::Value {
    static SITES: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    SITES.get_or_init(|| serde_json::from_str(include_str!("../../engine/src/freefall/sites.json")).unwrap_or_default())
}

/// The names `hear` can search on.
#[tauri::command]
fn searchable() -> Vec<String> {
    sites()["search"].as_object().map(|s| s.keys().cloned().collect()).unwrap_or_default()
}

fn search_url(site: &str, words: &str) -> Option<String> {
    let mut url = sites()["search"][site].as_str()?.to_string();
    for b in words.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    Some(url)
}

/// Until when the bar takes the keyboard back from windows that open.
static KEEP: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn keep_keyboard(hwnd: isize, time: D) {
    let Ok(mut keep) = KEEP.lock() else { return };
    if keep.replace(Instant::now() + time).is_some() {
        return; // the thread below is already at it
    }
    std::thread::spawn(move || {
        loop {
            {
                let Ok(mut keep) = KEEP.lock() else { return };
                // A click elsewhere is the user's own choice.
                if BUSY.load(SeqCst) || button_down() || keep.is_none_or(|end| Instant::now() >= end) {
                    *keep = None;
                    unsafe { LockSetForegroundWindow(LSFW_UNLOCK) };
                    return;
                }
                // Under the lock, so never after `yield_focus` ended it.
                if !in_front() {
                    unsafe { SetForegroundWindow(hwnd as _) };
                    note("the bar took the keyboard back");
                }
            }
            std::thread::sleep(D::from_millis(5));
        }
    });
}

/// "open Facebook and then ..." is still being said: Facebook opens behind the
/// bar. The keyboard stays here, or the rest would be typed into Facebook.
/// Only opens and searches ever come this way, never a click or a key.
/// front: heard by our own microphone, which needs no keyboard, so it opens
/// in front.
#[tauri::command]
async fn hear(window: tauri::WebviewWindow, name: String, search: Option<String>, front: Option<bool>) -> R<()> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if name.is_empty() || name.len() > 80 || search.as_ref().is_some_and(|s| s.is_empty() || s.len() > 300) {
        return Err("not a name".into());
    }
    let front = front.unwrap_or(false);
    if BUSY.load(SeqCst) || !(front || in_front()) || !data_dir()?.join("full-control").exists() {
        return Err("not now".into());
    }
    if front {
        return tauri::async_runtime::spawn_blocking(move || {
            let site = name.to_lowercase();
            let result = match search {
                Some(words) => win::open::open(&search_url(&site, &words).ok_or("open_not_found")?),
                None => match win::open::open_named(&name) {
                    Err(e) if e == "open_not_found" => {
                        win::open::open(sites()["open"][&site].as_str().ok_or("open_not_found")?)
                    }
                    r => r,
                },
            };
            keep_on_top(hwnd);
            result.map(|_| ())
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let _ = window.run_on_main_thread(|| unsafe {
        LockSetForegroundWindow(LSFW_LOCK);
    });
    keep_keyboard(hwnd, D::from_secs(12));
    let result = tauri::async_runtime::spawn_blocking(move || {
        let site = name.to_lowercase();
        if let Some(words) = search {
            return win::open::open_behind(&search_url(&site, &words).ok_or("open_not_found")?);
        }
        match win::open::open_behind(&name) {
            Err(e) if e == "open_not_found" => match sites()["open"][&site].as_str() {
                Some(url) => win::open::open_behind(url),
                None => Err(e),
            },
            r => r,
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    note(&format!("opened behind: {result:?}"));
    keep_keyboard(hwnd, D::from_secs(3));
    result.map(|_| ())
}

/// The user turned the microphone on (and not off since).
static MIC: AtomicBool = AtomicBool::new(false);

#[derive(serde::Serialize)]
struct MicReady {
    token: String,
    names: Vec<String>,
}

/// Starts the speech service. The names it may hear: the user's own list
/// first, then sites, then installed apps.
#[tauri::command]
async fn mic_on(app: tauri::AppHandle) -> R<MicReady> {
    tauri::async_runtime::spawn_blocking(move || {
        let token = app.try_state::<Services>().ok_or("No services")?.speech()?;
        let own = std::fs::read_to_string(data_dir()?.join("names.txt")).unwrap_or_default();
        let mut names: Vec<String> = own.trim_start_matches('\u{feff}').lines().map(|l| l.trim().to_string()).collect();
        names.extend(sites()["open"].as_object().into_iter().flat_map(|s| s.keys().cloned()));
        names.extend(win::open::app_names());
        let mut seen = std::collections::HashSet::new();
        names.retain(|n| !n.is_empty() && n.len() <= 60 && seen.insert(n.to_lowercase()));
        names.truncate(100);
        Ok(MicReady { token, names })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The tray icon carries a green dot while the microphone is on.
#[tauri::command]
fn mic_state(app: tauri::AppHandle, on: bool) {
    MIC.store(on, SeqCst);
    let Some(tray) = app.tray_by_id("main") else { return };
    let plain = tauri::include_image!("icons/icon.png");
    let (w, h) = (plain.width() as i32, plain.height() as i32);
    let mut rgba = plain.rgba().to_vec();
    if on {
        let r = w / 4;
        for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i as i32 % w - (w - r), i as i32 / w - (h - r));
            if x * x + y * y <= r * r {
                px.copy_from_slice(&[67, 192, 122, 255]);
            }
        }
    }
    let _ = tray.set_icon(Some(tauri::image::Image::new_owned(rgba, w as u32, h as u32)));
    let _ = tray.set_tooltip(Some(if on { "SkyAgent: the microphone is on" } else { "SkyAgent" }));
}

/// The click on the microphone is the permission: the browser's own question
/// does not fit in the bar. Only the bar's page, and only while the mic is on.
fn allow_microphone(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use webview2_com::{Microsoft::Web::WebView2::Win32::*, PermissionRequestedEventHandler};
    window.with_webview(|webview| {
        // SAFETY: called on the window's own thread, as WebView2 requires.
        let _ = unsafe {
            webview.controller().CoreWebView2().and_then(|core| {
                core.add_PermissionRequested(
                    &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                        let Some(args) = args else { return Ok(()) };
                        let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                        args.PermissionKind(&mut kind)?;
                        if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
                            args.SetState(if MIC.load(SeqCst) {
                                COREWEBVIEW2_PERMISSION_STATE_ALLOW
                            } else {
                                COREWEBVIEW2_PERMISSION_STATE_DENY
                            })?;
                        }
                        Ok(())
                    })),
                    &mut 0,
                )
            })
        };
    })
}

/// A separate copy for trying the bar: no brain, its own log. Tests only.
fn probing() -> bool {
    cfg!(debug_assertions) && std::env::var_os("SKYAGENT_PROBE").is_some()
}

/// What the microphone heard and was not a request, what started early, and why
/// a click was refused. Stays on this PC; only the newest lines are kept.
fn keep_line(line: &str) {
    let Ok(path) = data_dir().map(|d| d.join("heard.log")) else { return };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().collect();
    let cut = lines.len().saturating_sub(299);
    lines.drain(..cut);
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let new = format!("{secs} {}", line.chars().filter(|c| !c.is_control()).take(300).collect::<String>());
    lines.push(&new);
    let _ = std::fs::write(&path, lines.join("\n") + "\n");
}

#[tauri::command]
fn log_heard(line: &str) {
    keep_line(line);
}

/// One line in the probe's log. Never the words that were said.
#[tauri::command]
fn note(line: &str) {
    use std::io::Write;
    if probing()
        && let Ok(dir) = data_dir()
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("probe.log"))
    {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let _ = writeln!(f, "{ms} {line}");
    }
}

#[tauri::command]
async fn run(
    window: tauri::WebviewWindow,
    task: String,
    done: Option<Vec<String>>,
    maybe: Option<bool>,
    updates: Channel<String>,
    services: tauri::State<'_, Services>,
) -> R<()> {
    if task.trim().is_empty() || task.len() > 500 || task.chars().any(char::is_control) {
        return Err("Enter a single task".into());
    }
    let done: Vec<String> = done.unwrap_or_default().iter().take(8).map(|t| t.chars().take(200).collect()).collect();
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    if BUSY.swap(true, SeqCst) {
        return Err("Busy".into());
    }
    unsafe { LockSetForegroundWindow(LSFW_UNLOCK) };
    STOP.store(false, SeqCst);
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
        let ready = yield_focus(hwnd);
        let result = match ready {
            Ok(()) => tauri::async_runtime::spawn_blocking(move || {
                win::open::focus_an_app();
                win::open::open_early(&task);
                session(hwnd, &task, &done, maybe == Some(true), token, |s| {
                    updates.send(s).map_err(|e| e.to_string())
                })
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|result| result),
            Err(e) => Err(e),
        };
        result
    }
    .await;
    BUSY.store(false, SeqCst);
    result
}
fn main() {
    tauri::Builder::default()
        // A second launch shows the running bar at once.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            // Tests only: words that arrive as speech would, without keys.
            // `--hear`: a finished sentence, as from SkyAgent's own microphone.
            let how = args.get(1).map_or("", |a| a.as_str());
            if cfg!(debug_assertions) && (how == "--say" || how == "--hear") {
                let words = serde_json::to_string(&args[2..].join(" ")).unwrap_or_default();
                if let Some(window) = app.get_webview_window("main") {
                    if !window.is_visible().unwrap_or(false) {
                        show(app);
                    }
                    let _ = window.eval(if how == "--hear" {
                        format!("heard({{type:'final',text:{words}}})")
                    } else {
                        format!("spoken({words})")
                    });
                }
                return;
            }
            show(app)
        }))
        .setup(|app| {
            let local = data_dir()?;
            if !probing() {
                app.manage(Services::start());
            }
            tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                .data_directory(local.join(if probing() { "webview-probe" } else { "webview" }))
                .build()
                .and_then(|window| allow_microphone(&window))?;
            show(app.handle());
            if !probing() {
                watch::start(app.handle().clone());
            }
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
            TrayIconBuilder::with_id("main")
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
            run, preload, hear, searchable, note, log_heard, mic_on, mic_state, typing, leftover, stop, add, readiness, expand, hide, drag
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
                if let Some(services) = app.try_state::<Services>() {
                    services.shutdown();
                }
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
                &[],
                |step| {
                    println!("{step}");
                    Ok(())
                },
                0,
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
