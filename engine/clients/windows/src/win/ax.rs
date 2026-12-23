//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{Accessibility, AxAction, Foreground};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTextPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TextPatternId,
    UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowIsModalPropertyId,
};
use windows::core::BSTR;

use super::probe;
use freefall_client_core::plan::Mapping;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowRect, WindowFromPoint,
};

/// The app the task works in: the window in front or, while the user types in
/// our bar, the one behind it. Only for looking; see [`keyboard_window`].
pub(super) fn foreground() -> Option<Foreground> {
    // SAFETY: a plain read.
    let h = unsafe { GetForegroundWindow() };
    if super::input::our_window(h) {
        return super::open::behind_our_bar().and_then(describe);
    }
    describe(h)
}

/// The app that would get keys now: None while our bar has the keyboard.
pub(super) fn keyboard_window() -> Option<Foreground> {
    // SAFETY: a plain read.
    let h = unsafe { GetForegroundWindow() };
    if super::input::our_window(h) { None } else { describe(h) }
}

fn describe(h: HWND) -> Option<Foreground> {
    // SAFETY: read-only HWND queries. Resolve the hosted Store process as well.
    unsafe {
        if h.0.is_null() {
            return None;
        }
        // The taskbar takes over for a moment when a window closes or hides:
        // its buttons are not the app the task is about.
        if winlist::is_taskbar(&probe::class_name(h)) {
            return None;
        }
        let (pid, root) = probe::owner_of(h);
        if pid == std::process::id() || root == 0 {
            return None;
        }
        let owner = TargetBinding {
            pid,
            start_time: probe::start_time(pid)?,
        };
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        Some(Foreground {
            window: h.0 as isize,
            root,
            owner,
            bounds: [
                r.left as f64,
                r.top as f64,
                (r.right - r.left) as f64,
                (r.bottom - r.top) as f64,
            ],
        })
    }
}

type ActionRequest = (AxElement, AxAction, SyncSender<Result<&'static str, String>>);
struct ReadRequest {
    deadline: Instant,
    front: Foreground,
    mapping: Mapping,
    reply: SyncSender<Result<Vec<AxNode>, String>>,
    action: mpsc::Receiver<ActionRequest>,
}

// One apartment per session. A stalled provider cannot accumulate workers.
// A timed-out read loses its reply channel and can never perform an action.
fn reader(jobs: mpsc::Receiver<ReadRequest>) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    // SAFETY: balanced on this thread after all UIA objects have dropped.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    if let Ok(mut ax) = WinAx::new(false) {
        for job in jobs {
            if Instant::now() >= job.deadline {
                continue;
            }
            let f = job.front;
            ax.deadline = Some(job.deadline);
            ax.bound = Some(f);
            let result = ax.tree(f.owner, job.mapping.region, job.mapping.frame);
            if job.reply.send(result).is_ok()
                && let Ok((el, action, reply)) = job.action.recv_timeout(Duration::from_secs(1))
            {
                ax.deadline = Some(Instant::now() + Duration::from_secs(2));
                let _ = reply.send(ax.act(f.owner, &el, &action));
            }
        }
    }
    unsafe {
        CoUninitialize();
    }
}

use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
    assert!(UIA_HasKeyboardFocusPropertyId.0 == property::HAS_KEYBOARD_FOCUS);
    assert!(UIA_SelectionItemIsSelectedPropertyId.0 == property::IS_SELECTED);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;
/// Teams needs up to 0.7 s for its tree and an editor over 2 s.
const BACKGROUND_READ: Duration = Duration::from_millis(2500);
const ACTING_READ: Duration = Duration::from_millis(1500);

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

pub struct WinAx {
    deadline: Option<Instant>,
    worker: Option<SyncSender<ReadRequest>>,
    pending: Option<SyncSender<ActionRequest>>,
    bound: Option<Foreground>,
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    /// Which processes are WebView2, asked once per read.
    webviews: std::collections::HashMap<u32, bool>,
    last: Vec<UiaElement>,
    apps: super::apps::Watch,
}

impl WinAx {
    fn begin_read(
        &mut self,
        front: Foreground,
        mapping: Mapping,
        limit: Duration,
    ) -> Result<(SyncSender<ActionRequest>, freefall_client_core::backend::TreeReply), String> {
        let worker = self.worker.get_or_insert_with(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::spawn(move || reader(rx));
            tx
        });
        let (reply, rx) = mpsc::sync_channel(1);
        let (tx, action) = mpsc::sync_channel(1);
        worker
            .try_send(ReadRequest {
                deadline: Instant::now() + limit,
                front,
                mapping,
                reply,
                action,
            })
            .map_err(|_| "stale_target")?;
        Ok((tx, rx))
    }

    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            cache
                .AddProperty(windows::Win32::UI::Accessibility::UIA_IsOffscreenPropertyId)
                .map_err(err("offscreen"))?;
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                deadline: None,
                worker: None,
                pending: None,
                bound: None,
                background,
                uia,
                cache,
                store: Vec::new(),
                webviews: Default::default(),
                last: Vec::new(),
                apps: Default::default(),
            })
        }
    }

    /// Teams, To Do and others draw their page with Microsoft's WebView2, a
    /// program of its own. Inside the window in front, its elements count as
    /// that window's app. No other program's do.
    fn app_of(&mut self, pid: u32) -> u32 {
        let Some(f) = self.bound.filter(|f| f.owner.pid != pid) else {
            return pid;
        };
        let page = *self.webviews.entry(pid).or_insert_with(|| {
            probe::image_path(pid).is_some_and(|p| p.to_lowercase().ends_with("\\msedgewebview2.exe"))
        });
        if page { f.owner.pid } else { pid }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err("stale_target".into());
            }
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            if is_password || under_password {
                return Ok(UiaElement {
                    is_password: true,
                    ..Default::default()
                });
            }
            let r = if e.CachedIsOffscreen().is_ok_and(|b| b.as_bool()) {
                RECT::default()
            } else {
                e.CachedBoundingRectangle().unwrap_or_default()
            };
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: self.app_of(e.CachedProcessId().unwrap_or(0) as u32),
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                focused: cached_bool(e, property::HAS_KEYBOARD_FOCUS),
                selected: cached_bool(e, property::IS_SELECTED),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            // A field scrolled away is not in the table: its value would only cost time.
            if out.rect[2] > 0
                && self.bound.is_none_or(|f| f.owner.pid == out.process_id)
                && uia::reads_value(control_type, is_password, under_password)
                && e.CurrentIsPassword().is_ok_and(|v| !v.as_bool())
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn remember_apps(&mut self, fresh: bool) {
        self.apps.remember(fresh);
    }
    fn app_state(&mut self, name: &str) -> Option<freefall_client_core::protocol::AppState> {
        self.apps.state(name)
    }
    fn foreground(&self) -> Option<Foreground> {
        foreground()
    }
    fn unobstructed(&self, f: Foreground, x: f64, y: f64) -> bool {
        // SAFETY: read the actual top-level window at the destination.
        unsafe {
            let point = POINT {
                x: x.floor() as i32,
                y: y.floor() as i32,
            };
            super::input::step_aside(point);
            let hit = WindowFromPoint(point);
            let top = GetAncestor(hit, GA_ROOT);
            let now = foreground();
            let clear = (top.0 as isize == f.window || super::input::own_popup(top, f)) && now == Some(f);
            if !clear {
                super::open::note_stale(f, now, top);
            }
            clear
        }
    }
    fn request_tree(
        &mut self,
        front: Foreground,
        mapping: Mapping,
    ) -> Option<freefall_client_core::backend::TreeReply> {
        // Drop the action channel: a speculative read can never act.
        // Nobody waits for it, so a big app gets the time it needs.
        self.begin_read(front, mapping, BACKGROUND_READ).ok().map(|(_, rx)| rx)
    }

    fn front_tree(&mut self, front: Foreground, mapping: Mapping, acting: bool) -> Result<Vec<AxNode>, String> {
        self.pending = None;
        let (tx, rx) = self.begin_read(front, mapping, ACTING_READ)?;
        let tree = rx
            .recv_timeout(ACTING_READ)
            .map_err(|_| "stale_target")??;
        if acting {
            self.pending = Some(tx);
        }
        Ok(tree)
    }

    fn focus_takes_text(&mut self, search: bool) -> bool {
        // SAFETY: current-property reads on the focused element.
        unsafe {
            if super::input::our_window(GetForegroundWindow()) {
                return false;
            }
            let Ok(e) = self.uia.GetFocusedElement() else {
                return false;
            };
            if e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return false;
            }
            let editable = || {
                e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.CurrentIsReadOnly())
                    .is_ok_and(|b| !b.as_bool())
            };
            let role = e.CurrentControlType().map(|c| uia::role(c.0)).unwrap_or("");
            let names = [e.CurrentName(), e.CurrentAutomationId()];
            let names = names.map(|n| n.map(|n| n.to_string().to_lowercase()).unwrap_or_default());
            uia::takes_text(role, editable(), &names, search)
        }
    }

    fn focus_holds(&mut self, text: &str) -> bool {
        let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let want = flat(text);
        if want.is_empty() || !self.focus_takes_text(false) {
            return false;
        }
        // SAFETY: reads on the focused element, checked again for a password.
        unsafe {
            let Ok(e) = self.uia.GetFocusedElement() else {
                return false;
            };
            if e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return false;
            }
            let role = e.CurrentControlType().map(|c| uia::role(c.0)).unwrap_or("");
            let names = [e.CurrentName(), e.CurrentAutomationId(), e.CurrentHelpText()]
                .map(|n| n.map(|n| n.to_string().to_lowercase()).unwrap_or_default());
            if !uia::is_message_box(role, &names) {
                return false;
            }
            let value = e
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.CurrentValue())
                .map(|v| v.to_string())
                .unwrap_or_default();
            if flat(&value).contains(&want) {
                return true;
            }
            e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .and_then(|p| p.DocumentRange())
                .and_then(|r| r.GetText(8000))
                .is_ok_and(|t| flat(&t.to_string()).contains(&want))
        }
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.webviews.clear();
        self.last.clear();
        if target.pid == std::process::id() || probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        if let Some(f) = self.bound {
            if foreground() != Some(f) {
                return Err("stale_target".into());
            }
            // SAFETY: the foreground HWND and its hosted root were just checked.
            let root = unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(f.root), &self.cache) }
                .map_err(err("foreground"))?;
            if foreground() != Some(f) {
                return Err("stale_target".into());
            }
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        } else {
            let windows = probe::windows();
            let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
                .into_iter()
                .rev()
                .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
                .collect();
            let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
            for hwnd in winlist::ax_windows(&classes) {
                // A Store app is read from its CoreWindow: the frame around it
                // belongs to the frame host, and to_ax drops other processes' nodes.
                let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
                if pid != target.pid || super::input::our_window(probe::hwnd(hwnd)) {
                    continue; // changed owner between the list and the read
                }
                // SAFETY: a window of the target, checked just above.
                let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                    Ok(r) => r,
                    Err(_) => continue, // closed between the list and the read
                };
                let mut e = self.read(&root, false, 0)?;
                map_rects(&mut e, region, frame);
                self.last.push(e);
            }
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        if let Some(tx) = self.pending.take() {
            let (reply, rx) = mpsc::sync_channel(1);
            tx.send((element.clone(), action.clone(), reply))
                .map_err(|_| "stale_target")?;
            // Never retry an action whose outcome is unknown.
            return rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "uia: action outcome unknown")?;
        }
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        // SAFETY: fail closed if this control became a password field.
        if !unsafe { live.CurrentIsPassword() }.is_ok_and(|v| !v.as_bool()) {
            return Err("stale_target".into());
        }
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        if self.bound.is_some_and(|f| foreground() != Some(f)) || self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err("stale_target".into());
        }
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(err("act"))?;
        Ok(act.via())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts and times only; no name is printed and nothing is pressed.
    #[test]
    #[ignore = "reads the windows open on this PC"]
    fn times_reading_the_open_windows() {
        crate::win::init().unwrap();
        for w in probe::raw_windows() {
            let h = probe::hwnd(w.hwnd);
            if !w.visible || w.cloaked || w.tool || probe::title(w.hwnd).is_empty() {
                continue;
            }
            let (pid, root) = probe::owner_of(h);
            let Some(start_time) = probe::start_time(pid) else { continue };
            let exe = probe::image_path(pid).unwrap_or_default();
            let mut ax = WinAx::new(false).unwrap();
            ax.bound = Some(Foreground {
                window: w.hwnd,
                root,
                owner: TargetBinding { pid, start_time },
                bounds: [0.; 4],
            });
            let mut took = Vec::new();
            for _ in 0..3 {
                ax.store.clear();
                let t = Instant::now();
                // SAFETY: a read of one window's tree.
                let Ok(tree) = (unsafe { ax.uia.ElementFromHandleBuildCache(probe::hwnd(root), &ax.cache) }) else { continue };
                let got = t.elapsed().as_millis();
                let Ok(mut e) = ax.read(&tree, false, 0) else { continue };
                map_rects(&mut e, [-4000., -4000., 12000., 9000.], [12000, 9000]);
                let node = uia::to_ax(&e, &|p| (p == pid).then_some(start_time));
                let (table, _) =
                    freefall_client_core::privacy::element_table(&[node], TargetBinding { pid, start_time }, [12000, 9000]);
                took.push(format!("{got}+{} ms/{}", t.elapsed().as_millis() - got, table.len()));
            }
            println!("{:28} {}", exe.rsplit('\\').next().unwrap_or(""), took.join("  "));
        }
    }
}
