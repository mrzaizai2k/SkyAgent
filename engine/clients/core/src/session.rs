//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends, Foreground};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
        }
    }
}

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// Asks the user about a risky line (its summary). True only for a clear yes.
pub type Confirmer = Box<dyn FnMut(&str) -> bool>;

/// Opens an app, folder, Settings page or link by name; returns its kind.
pub type Opener = Box<dyn Fn(&str) -> Result<&'static str, String>>;

/// Positions only, no pictures: about 10 s while the screen moves, so a line
/// checked by a model still finds the picture it was planned from.
const KEEP_FRAMES: usize = 64;
const KEEP_TABLES: usize = 8;

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

struct PendingTree {
    front: Foreground,
    seq: u32,
    size: [u32; 2],
    reply: crate::backend::TreeReply,
}

#[derive(Default)]
struct TaskCapture {
    enabled: bool,
    pointer: bool,
    next: Option<Instant>,
    quiet: u32,
    dirty: bool,
    after_action: bool,
    stable_from: u32,
    read: Option<Instant>,
    acted: Option<Instant>,
    pending: Option<PendingTree>,
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    fronts: VecDeque<(u32, Option<Foreground>)>,
    capture: TaskCapture,
    generation: u32,
    verified_owner: bool,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    picture_only: bool,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    confirmer: Option<Confirmer>,
    opener: Option<Opener>,
    closer: Option<Opener>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            fronts: VecDeque::new(),
            capture: TaskCapture::default(),
            generation: 0,
            verified_owner: false,
            guard,
            tables: VecDeque::new(),
            last_table: None,
            picture_only: false,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            monitor: None,
            confirmer: None,
            opener: None,
            closer: None,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn screen_drive(&self) -> bool {
        self.verified_owner && self.requests_foreground()
    }

    fn requests_foreground(&self) -> bool {
        self.cfg.mode == Mode::Drive
            && self.binding().is_none()
            && self.cfg.platform.as_deref() == Some("windows")
            && self.cfg.owner_token.is_some()
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        self.verified_owner = false;
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() || self.requests_foreground() {
            capabilities.push(CAPABILITIES[1].to_string());
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            self.verified_owner = true;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_text_after(text, &[], false)
    }

    /// A new task that goes on from what was `done` while it was being said.
    /// `maybe`: overheard, so the brain decides whether it was a request.
    pub fn send_text_after(&mut self, text: &str, done: &[String], maybe: bool) -> Result<(), String> {
        if self.screen_drive() {
            self.b.ax.remember_apps(true);
        }
        let mut data = json!({ "text": text });
        if !done.is_empty() {
            data["done"] = json!(done);
        }
        if maybe {
            data["maybe"] = json!(true);
        }
        self.send(ev::INPUT_TEXT_APPEND, &data)
    }

    /// More words for the task that is running (`add`): the brain plans again
    /// with them instead of starting a new task.
    pub fn add_text(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text, "add": true }))
    }

    pub fn enable_task_capture(&mut self) {
        if self.screen_drive() {
            self.capture.enabled = true;
            self.b.capture.enable_repeats();
        }
    }

    /// One picture for the brain without the names on the screen: enough to
    /// see whether the page changed, and much cheaper.
    pub fn capture_now(&mut self) -> Result<bool, String> {
        self.picture_only = true;
        self.capture_once()
    }

    pub fn tick_capture(&mut self) -> Result<(), String> {
        if self.capture.next.is_some_and(|due| Instant::now() >= due) && !self.capture_once()? {
            return Err("Capture lost".into());
        }
        let Some(job) = self.capture.pending.take() else {
            return Ok(());
        };
        let tree = match job.reply.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.capture.pending = Some(job);
                return Ok(());
            }
            Ok(Ok(tree)) if self.b.ax.foreground() == Some(job.front) => tree,
            _ => {
                self.capture.read = None;
                return Ok(());
            }
        };
        self.capture.stable_from = self.seq + 1;
        let rows = privacy::element_table(&tree, job.front.owner, job.size);
        // Every picture of the same window since the read began.
        for seq in job.seq..=self.seq {
            self.send_table(seq, job.size, rows.clone())?;
        }
        Ok(())
    }

    fn observe_front(&mut self, front: Option<Foreground>, mapping: Mapping, changed: bool) -> Result<(), String> {
        let state = &mut self.capture;
        let switched = self.seq == self.generation;
        if changed || switched {
            // A page that keeps moving still gets its names: the read goes on
            // and its table counts for the pictures since it started. A line
            // by element re-reads the element before it acts.
            state.stable_from = self.seq;
            if switched {
                if state.pending.take().is_some() {
                    state.after_action = true;
                }
                self.last_table = None;
            }
            state.dirty = true;
        }
        let Some(f) = front else { return Ok(()) };
        if !state.pointer
            && state.pending.is_none()
            && (switched
                || state.read.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
                || (state.after_action && (!changed || state.acted.is_none_or(|t| t.elapsed() >= Duration::from_millis(250))))
                || (state.dirty && !changed && state.read.is_none_or(|t| t.elapsed() >= Duration::from_millis(400))))
        {
            if let Some(reply) = self.b.ax.request_tree(f, mapping) {
                state.pending = Some(PendingTree {
                    front: f,
                    seq: if state.dirty {
                        state.stable_from.max(self.seq.saturating_sub(15))
                    } else {
                        self.seq
                    },
                    size: mapping.frame,
                    reply,
                });
                state.read = Some(Instant::now());
                state.dirty = false;
                state.after_action = false;
            }
        } else if state.pending.is_none()
            && !state.dirty
            && let Some(rows) = self.last_table.as_ref()
        {
            self.send_table(self.seq, mapping.frame, (rows.0.clone(), false))?;
        }
        Ok(())
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let front = self.screen_drive().then(|| self.b.ax.foreground()).flatten();
        let start = Instant::now();
        let captured = self.now();
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        let changed = !frame.jpeg.is_empty();
        let state = &mut self.capture;
        state.quiet = if changed || state.pointer {
            0
        } else {
            (state.quiet + 1).min(5)
        };
        let delay = if state.enabled {
            [150, 150, 150, 300, 600, 1000][state.quiet as usize]
        } else {
            1000
        };
        state.next = Some(start + Duration::from_millis(delay));
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        let mut meta = json!(meta);
        let front = front.filter(|f| self.b.ax.foreground() == Some(*f));
        if self.screen_drive() {
            if self.fronts.back().map(|v| v.1) != Some(front) {
                self.generation = seq;
                self.b.ax.remember_apps(false);
                self.tables.clear();
                self.last_table = None;
            }
            self.fronts.push_back((seq, front));
            if self.fronts.len() > KEEP_FRAMES {
                self.fronts.pop_front();
            }
            if let Some(f) = front {
                let mut crop = [0i64; 4];
                for i in 0..2 {
                    let scale = size[i] as f64 / plan.region[i + 2];
                    let start = f.bounds[i] - plan.region[i];
                    crop[i] = (start * scale).ceil().max(0.) as i64;
                    crop[i + 2] = ((start + f.bounds[i + 2]) * scale).floor().min(size[i] as f64) as i64;
                }
                meta["foreground"] = json!([self.generation, crop]);
            }
        }
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            let tree = self.b.ax.tree(target, plan.region, size)?;
            self.send_table(seq, size, privacy::element_table(&tree, target, size))?;
        } else if self.screen_drive() {
            let mapping = Mapping {
                region: plan.region,
                frame: size,
            };
            if self.picture_only {
                return Ok(true);
            }
            if self.capture.enabled {
                return self.observe_front(front, mapping, changed).map(|_| true);
            }
            let rows = front
                .and_then(|f| {
                    let tree = self.b.ax.front_tree(f, mapping, false).ok()?;
                    (self.b.ax.foreground() == Some(f)).then(|| privacy::element_table(&tree, f.owner, size))
                })
                .unwrap_or_default();
            self.send_table(seq, size, rows)?;
        }
        Ok(true)
    }

    fn send_table(
        &mut self,
        seq: u32,
        size: [u32; 2],
        (elements, truncated): (Vec<AxElement>, bool),
    ) -> Result<(), String> {
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
            }
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = !self.stopped
                    && if self.confirmer.is_some() {
                        self.ask_user(&r.summary, r.check_focus.as_deref())?
                    } else {
                        self.cfg.confirm == ConfirmPolicy::Approve
                    };
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let state = match &q.app {
                    // Only the app that was asked for, never what else is open.
                    Some(name) if self.screen_drive() => self.b.ax.app_state(name),
                    _ => None,
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                        state,
                    },
                )?;
            }
            BrainEvent::Other(kind)
                if self.capture.enabled && matches!(kind.as_str(), "pointer.start" | "pointer.end") =>
            {
                if kind == "pointer.end" && self.b.input.held().iter().any(|key| key.starts_with("mouse_")) {
                    // An interrupted hold may have lost its gated release.
                    self.release_input();
                }
                self.capture.pointer = kind == "pointer.start";
                self.capture.stable_from = self.seq;
                self.capture.pending = None;
                self.capture.dirty = true;
                self.capture.after_action = true;
                self.capture.next = Some(Instant::now());
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            if self.queue.is_empty() {
                // A takeover during the UIA re-read already NACKed this command.
                break;
            }
            let observe = result.ok && self.capture.enabled;
            self.finished.push(result);
            self.queue.pop_front();
            if observe {
                self.send_results()?;
                self.capture.pending = None;
                self.capture.dirty = true;
                self.capture.after_action = true;
                self.capture.acted = Some(Instant::now());
                self.capture.stable_from = self.seq + 1;
                self.capture.quiet = 0;
                std::thread::sleep(Duration::from_millis(32));
                if self.poll_user()? != Decision::Ignore {
                    break;
                }
                if !self.capture_once()? {
                    return Err("Capture lost".into());
                }
            }
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        if let Line::Close { target } = &line {
            return self.close(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        let keyboard = events.iter().any(|e| {
            matches!(
                e,
                plan::PlannedEvent::KeyDown { .. } | plan::PlannedEvent::Unicode { .. }
            )
        });
        let mut guarded = None;
        if self.screen_drive() && (c.foreground_only || keyboard) {
            let front = self
                .fronts
                .iter()
                .find(|v| v.0 == seq)
                .and_then(|v| v.1)
                .filter(|f| seq >= self.generation && self.b.ax.foreground() == Some(*f))
                .ok_or("stale_target")?;
            guarded = Some(front);
            if c.foreground_only {
                for e in &events {
                    if let plan::PlannedEvent::MouseMove { x, y } = e
                        && !self.b.ax.unobstructed(front, *x, *y)
                    {
                        return Err("stale_target".into());
                    }
                }
            }
        }
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        let posted = match guarded {
            Some(f) => self.b.input.post_foreground(&events, f),
            None => self.b.input.post(&events, self.cfg.mode, target),
        };
        match posted {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Ask the user about risky lines instead of applying `ConfirmPolicy`.
    pub fn set_confirmer(&mut self, confirmer: Confirmer) {
        self.confirmer = Some(confirmer);
    }

    /// What `open "Name"` uses in drive mode.
    pub fn set_opener(&mut self, opener: Opener) {
        self.opener = Some(opener);
    }

    /// What `close "Name"` uses in drive mode.
    pub fn set_closer(&mut self, closer: Opener) {
        self.closer = Some(closer);
    }

    /// Answering takes the mouse or keyboard, so that input is not a takeover;
    /// anything done before it still counts.
    fn ask_user(&mut self, summary: &str, check_focus: Option<&str>) -> Result<bool, String> {
        self.poll_user()?;
        // Keys the agent holds would change what the user's own click does.
        if self.stopped || !self.b.input.held().is_empty() {
            return Ok(false);
        }
        if let Some(kind) = check_focus {
            // The brain's own question, never shown: it asks again for the
            // user when the answer is no.
            return Ok(match kind {
                "text" => self.b.ax.focus_takes_text(false),
                "search" => self.b.ax.focus_takes_text(true),
                // The text just typed is in the box that has the keyboard.
                "typed" => self.b.ax.focus_holds(summary),
                _ => false,
            });
        }
        let approved = self.confirmer.as_mut().is_some_and(|ask| ask(summary));
        if let Some(monitor) = self.monitor.as_mut() {
            // Esc twice or Stop during the question still ends the task: the
            // app's monitor repeats it on the next poll.
            monitor();
        }
        Ok(approved)
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; drive mode
    /// uses the client's launcher, and without one acting says so.
    fn open(&self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        if self.cfg.mode == Mode::Drive
            && let Some(opener) = &self.opener
        {
            return Ok(json!({ "via": "shell", "open": opener(name)? }));
        }
        Err("bad_command: this client cannot open apps or folders yet".into())
    }

    /// `close "name"`: no input events. Only in drive mode over the whole
    /// screen: a session limited to one app closes nothing.
    fn close(&self, name: &str) -> Result<Value, String> {
        if let CaptureScope::Private { .. } = &self.cfg.scope {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["close"] }));
        }
        if self.cfg.mode == Mode::Drive
            && let Some(closer) = &self.closer
        {
            return Ok(json!({ "via": "window-close", "close": closer(name)? }));
        }
        Err("bad_command: this client cannot close apps yet".into())
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let front = if self.screen_drive() {
            Some(
                self.fronts
                    .back()
                    .and_then(|v| v.1)
                    .filter(|f| self.b.ax.foreground() == Some(*f))
                    .ok_or("stale_target")?,
            )
        } else {
            None
        };
        let target = self
            .binding()
            .or_else(|| front.map(|f| f.owner))
            .ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = if let Some(f) = front {
            self.b.ax.front_tree(f, m, true).map_err(|_| "stale_target")?
        } else {
            self.b.ax.tree(target, m.region, m.frame)?
        };
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        if let Some(f) = front
            && self.b.ax.foreground() != Some(f)
        {
            return Err("stale_target".into());
        }
        if front.is_some() && self.poll_user()? != Decision::Ignore {
            return Err("input: interrupted".into());
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}
