//! Between tasks: pictures of the browser go to the brain on this PC, about
//! twice a second, so it knows the page before the user says anything
//! (engine/src/freefall/server/pages.py decides when the AI looks at one).
//! Only while a browser is in front and control of this PC is on. Private
//! windows are never shown. This connection never starts a task.
use crate::*;

const EVERY: D = D::from_millis(500);
const BROWSERS: [&str; 6] = ["msedge.exe", "chrome.exe", "brave.exe", "firefox.exe", "opera.exe", "vivaldi.exe"];
const PRIVATE: [&str; 5] = ["inprivate", "incognito", "private browsing", "ẩn danh", "riêng tư"];

/// A browser window with an ordinary page is in front.
fn browser_in_front() -> bool {
    let h = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    let Some(path) = win::probe::image_path(pid) else { return false };
    let exe = path.rsplit('\\').next().unwrap_or_default().to_lowercase();
    let title = win::probe::title(h as isize).to_lowercase();
    BROWSERS.contains(&exe.as_str()) && !PRIVATE.iter().any(|p| title.contains(p))
}

fn connect(app: &tauri::AppHandle) -> R<Client<WsTransport>> {
    let mut cfg = ClientConfig::new(&format!("{}/watch", freefall_windows::CLIENT_NAME)) /* the ending pages.py knows */;
    cfg.drive_consent = true;
    cfg.mode = Mode::Drive;
    cfg.owner_token = Some(app.state::<Services>().token()?);
    let ws = WsTransport::connect(BRAIN_URL, D::from_secs(2))?;
    let mut c = Client::new(cfg, ws, win::backends(None, false)?);
    let created = c.start(D::from_secs(5))?;
    let picked = if services::claude_picked() { "Anthropic" } else { "OpenAI" };
    if disclosure::recipients(&created, &disclosure::env_base_url) != [picked] {
        return Err("Unexpected screen recipient".into());
    }
    c.enable_task_capture();
    Ok(c)
}

pub fn start(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if win::init().is_err() {
            return;
        }
        let mut client: Option<Client<WsTransport>> = None;
        let mut wait = EVERY;
        loop {
            std::thread::sleep(wait);
            wait = EVERY;
            let allowed = data_dir().is_ok_and(|d| d.join("full-control").exists());
            if BUSY.load(SeqCst) || !allowed {
                client = None; // a task has the screen now
                continue;
            }
            let Some(c) = client.as_mut() else {
                if browser_in_front() {
                    client = connect(&app).map_err(|e| keep_line(&format!("watching: {e}"))).ok();
                    if client.is_none() {
                        wait = D::from_secs(5); // the brain is still starting
                    }
                }
                continue;
            };
            // Read what the brain sends, also while nothing is shown to it.
            let mut alive = true;
            for _ in 0..20 {
                match c.pump(D::from_millis(1)) {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            if alive && browser_in_front() {
                alive = c.capture_now().is_ok();
            }
            if !alive {
                client = None;
            }
        }
    });
}
