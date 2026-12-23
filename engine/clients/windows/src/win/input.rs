//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use freefall_client_core::backend::{Foreground, Input};
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GA_ROOTOWNER, GUITHREADINFO, GetAncestor, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo,
    GW_OWNER, GWL_STYLE, GetSystemMetrics, GetWindow, GetWindowLongW, WS_POPUP, GetWindowRect, GetWindowThreadProcessId, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

pub(super) fn our_window(h: HWND) -> bool {
    if h.0.is_null() {
        return false;
    }
    // WebView2 can host the child HWND in a different process.
    let ancestors = unsafe { [h, GetAncestor(h, GA_ROOT), GetAncestor(h, GA_ROOTOWNER)] };
    ancestors
        .into_iter()
        .any(|w| !w.0.is_null() && probe::pid_of(w) == std::process::id())
}

/// Our bar floats over other windows: move it to the other end of the screen
/// when it covers the point, so the click reaches what the model saw there.
pub(super) fn step_aside(point: POINT) {
    unsafe {
        let root = GetAncestor(WindowFromPoint(point), GA_ROOT);
        if !our_window(root) {
            return;
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut r = RECT::default();
        if GetWindowRect(root, &mut r).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(root, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        {
            return;
        }
        let work = info.rcWork;
        let y = if r.top < (work.top + work.bottom) / 2 {
            work.bottom - (r.bottom - r.top) - 8
        } else {
            work.top + 8
        };
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(root, None, r.left, y, 0, 0, flags);
        // Back to where the user put it, unless it was moved meanwhile.
        let root = root.0 as isize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let (h, mut now) = (HWND(root as *mut _), RECT::default());
            if GetWindowRect(h, &mut now).is_ok() && (now.left, now.top) == (r.left, y) {
                let _ = SetWindowPos(h, None, r.left, r.top, 0, 0, flags);
            }
        });
    }
}

/// A menu, panel or dialog of the program in front, over its own window
/// (CapCut's are windows of their own). Another program's never counts.
pub(super) fn own_popup(top: HWND, front: Foreground) -> bool {
    if !owned_by(top, front.owner) {
        return false;
    }
    let class = probe::class_name(top);
    // The desktop and the taskbar belong to the same program as a folder.
    if crate::winlist::is_taskbar(&class) || matches!(class.as_str(), "Progman" | "WorkerW") {
        return false;
    }
    // GA_ROOTOWNER skips the owner of a window that is no WS_POPUP.
    let first = |mut h: HWND| {
        for _ in 0..8 {
            // SAFETY: a plain query; no owner is an error.
            match unsafe { GetWindow(h, GW_OWNER) } {
                Ok(o) if !o.0.is_null() => h = o,
                _ => break,
            }
        }
        h
    };
    // SAFETY: a plain query on a window handle.
    unsafe {
        first(top) == first(probe::hwnd(front.window))
            || GetWindowLongW(top, GWL_STYLE) as u32 & WS_POPUP.0 != 0
    }
}

fn pointer_blocked(point: POINT) -> bool {
    step_aside(point);
    unsafe {
        let hit = WindowFromPoint(point);
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        our_window(hit) || (GetGUIThreadInfo(thread, &mut gui).is_ok() && our_window(gui.hwndCapture))
    }
}

fn batch_hits_our_window(records: &[Record], screen: keys::VirtualScreen) -> bool {
    let mut point = POINT::default();
    let cursor = unsafe { GetCursorPos(&mut point) }.is_ok().then_some(point);
    batch_hits(records, screen, cursor, pointer_blocked)
}

fn batch_hits(
    records: &[Record],
    screen: keys::VirtualScreen,
    mut point: Option<POINT>,
    blocked: impl Fn(POINT) -> bool,
) -> bool {
    for record in records {
        if let Record::Mouse { dx, dy, flags, .. } = *record {
            if flags & keys::MOUSEEVENTF_MOVE != 0 {
                point = Some(POINT {
                    x: screen[0] + ((i64::from(dx) * i64::from(screen[2])) >> 16) as i32,
                    y: screen[1] + ((i64::from(dy) * i64::from(screen[3])) >> 16) as i32,
                });
            }
            if point.is_none_or(&blocked) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_of_the_same_program_is_not_in_the_way() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW};
        use windows::core::w;
        let make = |style, owner: Option<HWND>| unsafe {
            CreateWindowExW(Default::default(), w!("STATIC"), w!(""), style, 0, 0, 10, 10, owner, None, None, None).unwrap()
        };
        let main = make(WS_OVERLAPPEDWINDOW, None);
        let (popup, dialog) = (make(WS_POPUP, None), make(WS_OVERLAPPEDWINDOW, Some(main)));
        let other = make(WS_OVERLAPPEDWINDOW, None);
        let pid = std::process::id();
        let owner = TargetBinding { pid, start_time: probe::start_time(pid).unwrap() };
        let front = Foreground { window: main.0 as isize, root: main.0 as isize, owner, bounds: [0., 0., 10., 10.] };
        assert!(owned_by(popup, owner), "owner");
        assert!(own_popup(dialog, front), "dialog");
        assert!(own_popup(popup, front), "popup");
        assert!(!own_popup(other, front), "a second main window is another place");
        let foreign = Foreground { owner: TargetBinding { pid: 4, ..owner }, ..front };
        assert!(!own_popup(popup, foreign), "another program's window is in the way");
        for h in [popup, dialog, other, main] {
            unsafe { DestroyWindow(h) }.unwrap();
        }
    }

    #[test]
    fn checks_cursor_and_each_mouse_destination_in_a_batch() {
        let screen = [-100, 0, 200, 100];
        let protected = |point: POINT| point.x >= 40;
        let movement = |x| Record::Mouse {
            dx: keys::absolute(x, screen[0], screen[2]).unwrap(),
            dy: keys::absolute(5.0, screen[1], screen[3]).unwrap(),
            data: 0,
            flags: keys::MOUSEEVENTF_MOVE | keys::MOUSEEVENTF_ABSOLUTE,
        };
        let down = Record::Mouse {
            dx: 0,
            dy: 0,
            data: 0,
            flags: 2,
        };
        let cursor = Some(POINT { x: 45, y: 5 });
        assert!(batch_hits(&[down.clone()], screen, cursor, protected));
        assert!(batch_hits(
            &[movement(-10.0), down.clone(), movement(40.0)],
            screen,
            cursor,
            protected
        ));
        assert!(!batch_hits(&[movement(39.0), down], screen, cursor, protected));
    }
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if our_window(h) {
                    return Err("input: SkyAgent window is protected".into());
                }
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if our_window(h) {
                    return Err("input: SkyAgent window is protected".into());
                }
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    // Programs that read the keyboard itself (Blender, games)
                    // know Shift only by its hardware code.
                    wScan: if scan == 0 && vk != 0 {
                        // SAFETY: a table lookup.
                        unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
                    } else {
                        scan
                    },
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(
        &mut self,
        events: &[PlannedEvent],
        target: Option<TargetBinding>,
        expected: Option<Foreground>,
    ) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): a held modifier or another window in front stops the line
        // within one pause. The user may move the mouse meanwhile; losing
        // the hooks (Esc twice can no longer be seen) still stops it.
        let user_input = || match monitor::user_input_count() {
            u64::MAX => u64::MAX,
            _ => 0,
        };
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let mut blocked = false;
        let mut stale = false;
        let mut sent = false;
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut |records, cleanup| {
                // Releasing already-held inputs must still work after refusal or takeover.
                if !cleanup && let Some(f) = expected {
                    let covered = |point| {
                        step_aside(point);
                        let top = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
                        top.0 as isize != f.window && !own_popup(top, f)
                    };
                    let mut pt = POINT::default();
                    let cursor = unsafe { GetCursorPos(&mut pt) }.is_ok().then_some(pt);
                    let now = super::ax::keyboard_window();
                    if now != Some(f) || batch_hits(records, screen, cursor, covered) {
                        let top = unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) };
                        super::open::note_stale(f, now, top);
                        stale = true;
                        return 0;
                    }
                }
                if !cleanup && batch_hits_our_window(records, screen) {
                    blocked = true;
                    return 0;
                }
                sent |= !cleanup;
                send(records)
            },
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        if stale {
            // Partial input cannot safely be replayed.
            return Err(if sent {
                "input: foreground changed during input"
            } else {
                "stale_target"
            }
            .into());
        }
        if blocked {
            return Err("input: SkyAgent window is protected".into());
        }
        driven?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn post_foreground(&mut self, events: &[PlannedEvent], front: Foreground) -> Result<&'static str, String> {
        self.drive(events, None, Some(front))
    }

    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target, None),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}
