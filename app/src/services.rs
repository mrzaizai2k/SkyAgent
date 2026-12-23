use crate::{D, Instant, R};
use freefall_client_core::{Client, ClientConfig, fakes, owner, transport::WsTransport};
use serde::Deserialize;
use std::{
    fs,
    net::TcpStream,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
};

const RESTARTS: usize = 3;
/// Up this long means healthy: earlier failures no longer count.
const HEALTHY: D = D::from_secs(60);

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    distro: Option<String>,
    wsl_root: Option<String>,
    codex_bin: Option<String>,
    #[serde(default)]
    dexter_command: Vec<String>,
    /// "chatgpt" (the default) or "claude"; the brain reads it for each task.
    #[allow(dead_code)]
    planner: Option<String>,
    /// Minutes of speech a day that may go to Gemini (120); read by live_relay.py.
    #[allow(dead_code)]
    speech_minutes: Option<f64>,
}

fn config_path() -> R<PathBuf> {
    Ok(crate::data_dir()?.join("config.json"))
}

fn read_config() -> R<serde_json::Map<String, serde_json::Value>> {
    let path = config_path()?;
    match fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// True when Claude is the brain, false for ChatGPT.
pub fn claude_picked() -> bool {
    read_config().is_ok_and(|c| c.get("planner").and_then(|p| p.as_str()) == Some("claude"))
}

/// Save the brain picked in the tray menu; every other setting stays.
pub fn pick_brain(claude: bool) -> R<()> {
    let mut config = read_config()?;
    config.insert("planner".into(), if claude { "claude" } else { "chatgpt" }.into());
    let path = config_path()?;
    let next = path.with_extension("json.new");
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    fs::write(&next, text).map_err(|e| e.to_string())?;
    fs::rename(&next, &path).map_err(|e| e.to_string())
}

impl Config {
    fn load() -> R<Self> {
        let path = config_path()?;
        match fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn launch(&self, service: &str, token: Option<&str>) -> R<OwnedChild> {
        let mut cmd = Command::new("wsl.exe");
        cmd.creation_flags(0x08000000);
        if let Some(distro) = &self.distro {
            cmd.args(["-d", distro]);
        }
        cmd.args([
            "--exec",
            "bash",
            "-c",
            &include_str!("../brain.sh").replace('\r', ""),
            "skyagent",
            self.wsl_root.as_deref().unwrap_or("~"),
            service,
        ]);
        if service == "dexter" {
            cmd.args(&self.dexter_command);
        }
        let mut exported = std::env::var("WSLENV").unwrap_or_default();
        if let Some(token) = token {
            cmd.env("FREEFALL_OWNER_TOKEN", token);
            exported.push_str(":FREEFALL_OWNER_TOKEN/u");
        }
        if let Some(bin) = &self.codex_bin {
            cmd.env("FREEFALL_CODEX_BIN", bin);
            exported.push_str(":FREEFALL_CODEX_BIN/u");
        }
        if service == "brain" {
            cmd.env("SKYAGENT_LEARNED", crate::learned_file()?);
            // "/p" turns the Windows path into its WSL one.
            exported.push_str(":SKYAGENT_LEARNED/p");
            cmd.env("SKYAGENT_CONFIG", config_path()?);
            exported.push_str(":SKYAGENT_CONFIG/p");
        }
        if service == "speech" {
            cmd.env("SKYAGENT_GEMINI_KEY", crate::data_dir()?.join("gemini-key.txt"));
            cmd.env("SKYAGENT_CONFIG", config_path()?);
            exported.push_str(":SKYAGENT_GEMINI_KEY/p:SKYAGENT_CONFIG/p");
        }
        cmd.env("WSLENV", exported.trim_start_matches(':'))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(OwnedChild)
            .map_err(|e| format!("Cannot launch {service} in WSL: {e}"))
    }
}

struct OwnedChild(Child);

impl OwnedChild {
    fn alive(&mut self) -> R<bool> {
        self.0
            .try_wait()
            .map(|s| s.is_none())
            .map_err(|e| e.to_string())
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        // EOF asks the WSL wrapper to shut down its own process group.
        drop(self.0.stdin.take());
        let deadline = Instant::now() + D::from_secs(4);
        while self.alive().unwrap_or(false) && Instant::now() < deadline {
            thread::sleep(D::from_millis(50));
        }
        if self.alive().unwrap_or(false) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn port(n: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], n).into(), D::from_millis(120)).is_ok()
}

pub struct Services {
    state: Arc<Mutex<R<String>>>,
    closing: Arc<AtomicBool>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    speech: Mutex<Option<(OwnedChild, String)>>,
}

impl Services {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(Err("Starting Dexter and brain…".into())));
        let closing = Arc::new(AtomicBool::new(false));
        let status = Arc::clone(&state);
        let shutdown = Arc::clone(&closing);
        let worker = thread::spawn(move || {
            if let Err(error) = supervise(&status, &shutdown) {
                *status.lock().unwrap() = Err(error);
            }
        });
        Self {
            state,
            closing,
            worker: Mutex::new(Some(worker)),
            speech: Mutex::new(None),
        }
    }

    pub fn token(&self) -> R<String> {
        self.state.lock().unwrap().clone()
    }

    /// The bar opened: the brain gets its planner ready. Nothing on the
    /// screen is read or sent.
    pub fn wake(&self) {
        if let Ok(token) = self.token() {
            thread::spawn(move || {
                let mut config = ClientConfig::new(freefall_windows::CLIENT_NAME);
                config.owner_token = Some(token);
                let ws = WsTransport::connect(crate::BRAIN_URL, D::from_secs(2))?;
                let mut client = Client::new(config, ws, fakes::backends(None).0);
                client.start(D::from_secs(2))?;
                thread::sleep(D::from_millis(500)); // leaving at once would cancel it
                Ok::<(), String>(())
            });
        }
    }

    /// The speech service, started with the first click on the microphone.
    /// Its token.
    pub fn speech(&self) -> R<String> {
        let mut speech = self.speech.lock().map_err(|e| e.to_string())?;
        if let Some((child, token)) = speech.as_mut()
            && child.alive()?
            && port(8767)
        {
            return Ok(token.clone());
        }
        let replacing = speech.is_some();
        drop(speech.take());
        let deadline = Instant::now() + D::from_secs(5);
        while replacing && Instant::now() < deadline && port(8767) {
            thread::sleep(D::from_millis(150));
        }
        if port(8767) {
            return Err("Port 8767 is occupied by another process".into());
        }
        let token = owner::random_hex()?;
        let mut child = Config::load()?.launch("speech", Some(&token))?;
        ready(&mut child, "speech", 8767, &self.closing)?;
        *speech = Some((child, token.clone()));
        Ok(token)
    }

    pub fn shutdown(&self) {
        if let Ok(mut speech) = self.speech.lock() {
            drop(speech.take());
        }
        self.closing.store(true, SeqCst);
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn ready(child: &mut OwnedChild, name: &str, endpoint: u16, closing: &AtomicBool) -> R<()> {
    let limit = Instant::now() + D::from_secs(300);
    while !closing.load(SeqCst) && Instant::now() < limit {
        if !child.alive()? {
            return Err(format!(
                "{name} exited during startup. See {name}.log in the WSL SkyAgent folder."
            ));
        }
        if port(endpoint) {
            return Ok(());
        }
        thread::sleep(D::from_millis(150));
    }
    Err(format!(
        "{name} did not become ready. See {name}.log in the WSL SkyAgent folder."
    ))
}

fn supervise(state: &Mutex<R<String>>, closing: &AtomicBool) -> R<()> {
    let cfg = Config::load()?;
    let mut dexter = None;
    let mut brain: Option<OwnedChild> = None;
    let mut attempts = 0;
    let mut dexter_probe = Instant::now();
    let mut up_since = Instant::now();
    while !closing.load(SeqCst) {
        if let Some(child) = &mut brain {
            if child.alive()? {
                if up_since.elapsed() > HEALTHY {
                    attempts = 1;
                }
                if dexter_probe.elapsed() < D::from_secs(10) {
                    thread::sleep(D::from_millis(500));
                    continue;
                }
                dexter_probe = Instant::now();
                if port(8766) {
                    continue;
                }
            }
        }
        if attempts > RESTARTS {
            return Err("Brain or Dexter failed after 3 restart attempts. See brain.log and dexter.log in WSL.".into());
        }
        if attempts > 0 {
            *state.lock().unwrap() = Err(format!("Restarting services ({attempts}/{RESTARTS})…"));
        }
        let replacing_brain = brain.is_some();
        drop(brain.take());
        if replacing_brain {
            // WSL's Windows localhost relay can outlive the Linux listener.
            let deadline = Instant::now() + D::from_secs(5);
            while !closing.load(SeqCst) && Instant::now() < deadline && port(8765) {
                thread::sleep(D::from_millis(150));
            }
        }
        if closing.load(SeqCst) {
            break;
        }
        let mut start = || -> R<(OwnedChild, String)> {
            if !port(8766) {
                drop(dexter.take());
                let mut child = cfg.launch("dexter", None)?;
                ready(&mut child, "dexter", 8766, closing)?;
                dexter = Some(child);
            }
            if port(8765) {
                return Err("Port 8765 is occupied by another process".into());
            }
            let token = owner::random_hex()?;
            let mut child = cfg.launch("brain", Some(&token))?;
            ready(&mut child, "brain", 8765, closing)?;
            let mut config = ClientConfig::new(freefall_windows::CLIENT_NAME);
            config.owner_token = Some(token.clone());
            let ws = WsTransport::connect(crate::BRAIN_URL, D::from_secs(4))?;
            // Verify ownership before marking ready, with no capture or input.
            Client::new(config, ws, fakes::backends(None).0).start(D::from_secs(5))?;
            Ok((child, token))
        };
        match start() {
            Ok((child, token)) => {
                brain = Some(child);
                up_since = Instant::now();
                *state.lock().unwrap() = Ok(token);
            }
            Err(error) if attempts == RESTARTS || error.starts_with("Port 8765") => {
                return Err(error);
            }
            Err(error) => {
                *state.lock().unwrap() = Err(error);
                thread::sleep(D::from_millis(750));
            }
        }
        attempts += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_and_overrides() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.distro.is_none() && cfg.wsl_root.is_none() && cfg.dexter_command.is_empty());
        let cfg: Config = serde_json::from_str(
            r#"{"distro":"Local Linux","planner":"claude","speech_minutes":30,"dexter_command":["local-dexter","serve"]}"#,
        )
        .unwrap();
        assert_eq!(cfg.distro.as_deref(), Some("Local Linux"));
        assert_eq!(cfg.dexter_command, ["local-dexter", "serve"]);
        assert!(serde_json::from_str::<Config>(r#"{"disttro":"typo"}"#).is_err());
    }
}
