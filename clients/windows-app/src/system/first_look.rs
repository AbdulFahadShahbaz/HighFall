//! The first look (onboarding's agent page, Mac AppState.runFirstLook): a
//! dry run of [`FIRST_LOOK_TEXT`] before the disclosure and before any
//! permission. Its brain is one this app starts on this computer for it,
//! on a free loopback port, with the Demo model and no keys; its session
//! captures nothing (plain frames from the core's fake capture, no input
//! backend that posts, no hooks) and runs in Dry run, so the planned
//! commands are only reported. The brain is stopped when it ends.
//!
//! [`run`] is the session part and is tested against a scripted brain;
//! [`run_with_own_brain`] adds the brain process and the WebSocket.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::transport::{Transport, WsTransport};
use freefall_client_core::{Client, ClientConfig};

use crate::host::{BrainManager, BrainSpec};
use crate::pages::onboarding::FIRST_LOOK_TEXT;
use crate::store::MemVault;
use crate::store::models;

/// How long session.create may take.
const START_WAIT: Duration = Duration::from_secs(10);
/// How long the whole first look may take.
pub const WAIT: Duration = Duration::from_secs(60);
/// How long the WebSocket connect may take.
const CONNECT_WAIT: Duration = Duration::from_secs(5);
/// A plain frame this often while the task runs (the brain checks its work).
const FRAME_EVERY: Duration = Duration::from_millis(700);

/// The brain the first look starts: the Demo model, no keys, no speech.
pub fn brain_spec(url: &str) -> BrainSpec {
    BrainSpec {
        url: url.to_string(),
        app_provider: Some(models::spec(models::DEMO, "")),
        stt: None,
        stt_language: None,
        key_accounts: Vec::new(),
    }
}

/// The session's config: Dry run, Windows shortcuts, the owner token.
pub fn config(owner_token: Option<String>) -> ClientConfig {
    let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
    cfg.platform = Some("windows".into());
    cfg.mode = Mode::DryRun;
    cfg.drive_consent = false;
    cfg.owner_token = owner_token;
    cfg
}

/// What the first look did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Done {
    /// The command lines the brain planned (never posted).
    pub planned: Vec<String>,
    /// What the brain said, last.
    pub said: Option<String>,
    /// From the click to the task's end.
    pub ms: u64,
}

/// The agent page's line for a finished first look.
pub fn summary(d: &Done) -> String {
    let what = if d.planned.is_empty() {
        "no command".to_string()
    } else {
        format!("\u{201C}{}\u{201D}", d.planned.join("\u{201D}, \u{201C}"))
    };
    format!(
        "Done in {:.1} s with the Demo model: Freefall planned {what} and touched nothing.",
        d.ms as f64 / 1000.0
    )
}

/// The session part: start, a plain frame, the text, then events until
/// the task is done or stopped. `stop` ends it early.
pub fn run<T: Transport>(
    c: &mut Client<T>,
    text: &str,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<Done, String> {
    let t0 = Instant::now();
    c.start(START_WAIT)?;
    c.capture_once()?;
    c.send_text(text)?;
    let mut last_frame = Instant::now();
    let mut task: Option<String> = None;
    let mut done = Done::default();
    loop {
        if stop() {
            return Err("Stopped before it finished.".into());
        }
        if t0.elapsed() > wait {
            return Err("The first look took too long; try again.".into());
        }
        if last_frame.elapsed() >= FRAME_EVERY {
            c.capture_once()?;
            last_frame = Instant::now();
        }
        let Some(e) = c.pump(Duration::from_millis(100))? else {
            continue;
        };
        match e {
            BrainEvent::Commands(cmds) => done.planned.extend(cmds.cmds.into_iter().map(|x| x.line)),
            BrainEvent::Say(s) => done.said = Some(s.text),
            BrainEvent::Error(e) => return Err(e.message),
            BrainEvent::TaskUpdated(t) => {
                let id = task.get_or_insert_with(|| t.task_id.clone());
                if *id != t.task_id {
                    continue;
                }
                match t.state.as_str() {
                    "done" => {
                        done.ms = t0.elapsed().as_millis() as u64;
                        return Ok(done);
                    }
                    "stopped" => {
                        return Err(t
                            .notes
                            .last()
                            .cloned()
                            .unwrap_or_else(|| "The first look stopped before it finished.".into()));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// A free loopback port for the first look's brain.
fn free_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

/// The whole first look: its own brain (Demo model, no keys, logs in
/// `logs/first-look`), a session that captures nothing, then the brain is
/// stopped. Off the UI thread: it starts a process and waits for it.
pub fn run_with_own_brain(exe: PathBuf, logs: PathBuf, stop: &dyn Fn() -> bool) -> Result<Done, String> {
    let clicked = Instant::now();
    let logs = logs.join("first-look");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let url = format!("ws://127.0.0.1:{}/v1/session", free_port()?);
    let mut brain = BrainManager::new(exe, Arc::new(MemVault::new()), logs);
    let (url, token, notes) = brain.ensure(&brain_spec(&url))?;
    if token.is_none() {
        // Never a brain this app did not start.
        return Err(notes
            .into_iter()
            .next()
            .unwrap_or_else(|| "The first look needs the brain that comes with Freefall.".into()));
    }
    let r = (|| {
        let t = WsTransport::connect(&url, CONNECT_WAIT)?;
        let (backends, _handles) = fakes::backends(None);
        let mut c = Client::new(config(token), t, backends);
        run(&mut c, FIRST_LOOK_TEXT, WAIT, stop)
    })();
    brain.stop();
    // From the click, as the Mac shows it: the brain's start included.
    r.map(|d| Done {
        ms: clicked.elapsed().as_millis() as u64,
        ..d
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::protocol::ev;
    use freefall_client_core::transport::{Incoming, MemTransport, mem_pair};
    use serde_json::{Value, json};

    struct Brain(MemTransport);

    impl Brain {
        fn say(&mut self, kind: &str, data: Value) {
            let env = json!({"type": kind, "id": "e", "session": "s", "ts": 1.0, "data": data});
            self.0.send_text(env.to_string()).unwrap();
        }
        /// Every text event the client sent so far, by type.
        fn sent(&mut self) -> Vec<(String, Value)> {
            let mut out = vec![];
            while let Ok(Some(m)) = self.0.recv(Duration::from_millis(20)) {
                if let Incoming::Text(t) = m {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    out.push((v["type"].as_str().unwrap_or("").to_string(), v["data"].clone()));
                }
            }
            out
        }
    }

    #[test]
    fn the_first_look_is_a_dry_run_with_the_demo_model_and_no_keys() {
        let s = brain_spec("ws://127.0.0.1:9/v1/session");
        assert_eq!(s.app_provider.as_deref(), Some("fake:demo"));
        assert!(s.key_accounts.is_empty() && s.stt.is_none());
        let cfg = config(Some("tok".into()));
        assert_eq!(cfg.mode, Mode::DryRun);
        assert!(!cfg.drive_consent);
        assert_eq!(cfg.owner_token.as_deref(), Some("tok"));

        let (client_end, brain_end) = mem_pair();
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s", "brain": "freefall/test"}));
        brain.say(ev::COMMANDS, json!({"cmds": [{"cmd_id": "c1", "line": "scroll 0 -5"}]}));
        brain.say(ev::SAY, json!({"text": "Scrolled."}));
        brain.say(
            ev::TASK_UPDATED,
            json!({"task_id": 1, "state": "done", "title": "scroll down"}),
        );
        let (backends, handles) = fakes::backends(None);
        // The owner proof is the core's (tested there): no token here.
        let mut c = Client::new(config(None), client_end, backends);
        let d = run(&mut c, FIRST_LOOK_TEXT, Duration::from_secs(10), &|| false).unwrap();
        assert_eq!(d.planned, vec!["scroll 0 -5"]);
        assert_eq!(d.said.as_deref(), Some("Scrolled."));
        assert!(handles.posted.borrow().is_empty(), "a dry run posts nothing");
        let sent = brain.sent();
        let create = sent.iter().find(|(k, _)| k == ev::SESSION_CREATE).unwrap();
        assert_eq!(create.1["mode"], "dry-run");
        assert!(sent.iter().any(|(_, d)| d.to_string().contains(FIRST_LOOK_TEXT)));
        assert!(summary(&d).contains("\u{201C}scroll 0 -5\u{201D}"));
    }

    /// The real brain with the Demo model (a local process on a loopback
    /// port; the session still uses fakes and Dry run). Needs the brain's
    /// python: `cargo test -- --ignored first_look_runs_against`.
    #[test]
    #[ignore]
    fn the_first_look_runs_against_the_real_demo_brain() {
        let logs = crate::host::logs::tests::scratch("first-look-real");
        let exe = std::env::current_exe().unwrap();
        let d = run_with_own_brain(exe, logs, &|| false).unwrap();
        assert!(!d.planned.is_empty(), "{d:?}");
        eprintln!("{}", summary(&d));
    }

    #[test]
    fn a_stopped_first_look_says_why() {
        let (client_end, brain_end) = mem_pair();
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s", "brain": "freefall/test"}));
        brain.say(
            ev::TASK_UPDATED,
            json!({"task_id": 1, "state": "stopped", "title": "x", "notes": ["no frame"]}),
        );
        let (backends, _) = fakes::backends(None);
        let mut c = Client::new(config(None), client_end, backends);
        assert_eq!(
            run(&mut c, FIRST_LOOK_TEXT, Duration::from_secs(10), &|| false),
            Err("no frame".into())
        );
        let (client_end, brain_end) = mem_pair();
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s", "brain": "freefall/test"}));
        let (backends, _) = fakes::backends(None);
        let mut c = Client::new(config(None), client_end, backends);
        assert_eq!(
            run(&mut c, FIRST_LOOK_TEXT, Duration::from_secs(10), &|| true),
            Err("Stopped before it finished.".into())
        );
    }
}
