//! The disclosure before the first frame (F09, Mac `Disclosure.Consent`):
//! between session.created and the first capture the worker names every
//! recipient (the planner, the safety checker, speech-to-text, a remote
//! brain) and waits for the user's yes. The answer is kept per recipient
//! set in `~/.freefall/client-consent.json`, shared with the CLI, so it is
//! asked again only when the set grows.
//!
//! The worker blocks while the UI asks: a [`ConsentAsker`] shows the
//! question (P4's modal) and returns the answer.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use freefall_client_core::consent::Gate;
use freefall_client_core::disclosure;
use freefall_client_core::protocol::SessionCreated;

use crate::contracts::CaptureChoice;

/// Asks the user whether `recipients` may receive what `sharing` says.
/// Blocks the worker until answered; false for no (or no answer).
pub trait ConsentAsker: Send {
    fn ask(&self, recipients: &[String], sharing: &str) -> bool;
}

/// Answers every question the same way: the self-test (no screen, the demo
/// model) and tests.
pub struct FixedAnswer(pub bool);

impl ConsentAsker for FixedAnswer {
    fn ask(&self, _: &[String], _: &str) -> bool {
        self.0
    }
}

/// One question for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsentQuestion {
    pub recipients: Vec<String>,
    pub sharing: String,
}

/// How long the worker waits for the UI's answer before it takes a no.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10 * 60);

/// A [`ConsentAsker`] that hands the question to the UI thread (`post`,
/// e.g. a queue plus PostMessageW) and waits for the answer on a channel.
/// The UI answers through the [`Sender`] from [`channel_asker`].
pub struct ChannelAsker {
    post: Box<dyn Fn(ConsentQuestion) + Send>,
    answers: Mutex<Receiver<bool>>,
    wait: Duration,
}

/// A [`ChannelAsker`] and the sender the UI answers on.
pub fn channel_asker(post: Box<dyn Fn(ConsentQuestion) + Send>, wait: Duration) -> (ChannelAsker, Sender<bool>) {
    let (tx, rx) = channel();
    (
        ChannelAsker {
            post,
            answers: Mutex::new(rx),
            wait,
        },
        tx,
    )
}

impl ConsentAsker for ChannelAsker {
    fn ask(&self, recipients: &[String], sharing: &str) -> bool {
        let Ok(rx) = self.answers.lock() else { return false };
        // A late answer to an earlier question is not this one's.
        while rx.try_recv().is_ok() {}
        (self.post)(ConsentQuestion {
            recipients: recipients.to_vec(),
            sharing: sharing.to_string(),
        });
        rx.recv_timeout(self.wait).unwrap_or(false)
    }
}

/// What is shared and how to stop, shown with the question.
pub fn sharing_line(capture: &CaptureChoice) -> String {
    let what = match capture {
        CaptureChoice::WholeScreen { display } => format!("your screen (display {})", (*display).max(1)),
        CaptureChoice::App { exe } => format!("only the windows of {exe} (Private mode)"),
    };
    format!(
        "Freefall shares {what}, the text you type or say and the text of the app you use while a session is open. \
         Press Esc twice or your stop shortcut to stop everything."
    )
}

/// Everyone who receives the screen: the brain's planner, checker and
/// speech-to-text from session.created, and the brain itself when it is
/// not on this computer.
pub fn recipients(created: &SessionCreated, brain_url: &str) -> Vec<String> {
    let mut r = disclosure::recipients(created, &disclosure::env_base_url);
    if let Some(b) = disclosure::brain_recipient(brain_url) {
        if !r.contains(&b) {
            r.push(b);
        }
    }
    r
}

/// Ok when the user accepted every recipient (now, or before for the same
/// set); the error is the reason nothing is shared. `path` None remembers
/// nothing (every session asks).
pub fn check(
    path: Option<PathBuf>,
    created: &SessionCreated,
    brain_url: &str,
    capture: &CaptureChoice,
    asker: Rc<dyn ConsentAsker>,
) -> Result<(), String> {
    let who = recipients(created, brain_url);
    let sharing = sharing_line(capture);
    let (asked_who, asked_sharing) = (who.clone(), sharing.clone());
    let ask = Box::new(move |_question: &str| {
        Some(
            if asker.ask(&asked_who, &asked_sharing) {
                "y"
            } else {
                "n"
            }
            .to_string(),
        )
    });
    Gate::new(path, false, ask).check(&who, &mut |_| {})
}

/// The Live model the app asks for (Mac `LiveProviders.forApp`): the
/// user's choice when it is a Live model the app knows, else the brain's
/// default. Always sent explicitly, so the company disclosed is the one
/// that receives the screen and the voice.
pub const LIVE_DEFAULT: &str = "gemini-live:gemini-live-1";
const LIVE_VENDORS: &[&str] = &[
    "gemini-live",
    "gemini",
    "gemini-duplex",
    "openai-realtime",
    "realtime",
    "openai",
];

pub fn live_provider(setting: &str) -> String {
    let s = setting.trim();
    let vendor = s.split(':').next().unwrap_or("").to_ascii_lowercase();
    if !s.is_empty() && LIVE_VENDORS.contains(&vendor.as_str()) {
        s.to_string()
    } else {
        LIVE_DEFAULT.to_string()
    }
}

/// The Live model the disclosure names while Live is on: the one Live was
/// started with (`running`), else the setting's. A live_provider change
/// while Live runs moves nothing until Live is turned on again.
pub fn shown_live_provider(running: Option<&str>, setting: &str) -> String {
    running.map_or_else(|| live_provider(setting), live_provider)
}

/// Everyone who receives data while Live is on: the session's recipients
/// plus the Live model's company (Mac `recipients(includeLive: true)`).
pub fn live_recipients(session: &[String], live_spec: &str) -> Vec<String> {
    let mut who = session.to_vec();
    if let Some(c) = disclosure::recipient(live_spec, &disclosure::env_base_url)
        && !who.contains(&c)
    {
        who.push(c);
    }
    who
}

/// What Live shares, shown with the question.
pub const LIVE_SHARING: &str = "Live streams your screen and your microphone to the Live model while it is on. \
                                Turn Live off, or press Esc twice, to stop.";

/// Ok when every name in `who` was accepted before (the same consent file
/// as the session's) or the user accepts now (`ask`, the disclosure); the
/// error says why Live stays off. Nothing streams before this is Ok.
pub fn check_recipients(
    path: Option<PathBuf>,
    who: &[String],
    mut ask: Box<dyn FnMut() -> bool>,
) -> Result<(), String> {
    let ask = Box::new(move |_question: &str| Some(if ask() { "y" } else { "n" }.to_string()));
    Gate::new(path, false, ask).check(who, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::logs::tests::scratch;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn created(provider: &str) -> SessionCreated {
        serde_json::from_value(serde_json::json!({
            "session": "s_1", "brain": "freefall/0.3", "provider": provider, "decider": "local"
        }))
        .unwrap()
    }

    struct Counting(Arc<AtomicU32>, bool);
    impl ConsentAsker for Counting {
        fn ask(&self, recipients: &[String], sharing: &str) -> bool {
            assert!(sharing.contains("Esc twice"), "{sharing}");
            assert!(!recipients.is_empty());
            self.0.fetch_add(1, Ordering::SeqCst);
            self.1
        }
    }

    #[test]
    fn asked_once_per_recipient_set_and_again_when_it_grows() {
        let dir = scratch("consent");
        let path = dir.join("client-consent.json");
        let url = "ws://127.0.0.1:8765/v1/session";
        let screen = CaptureChoice::WholeScreen { display: 1 };
        let asks = Arc::new(AtomicU32::new(0));
        let yes: Rc<dyn ConsentAsker> = Rc::new(Counting(asks.clone(), true));
        let first = created("openai:gpt-6-luna");
        check(Some(path.clone()), &first, url, &screen, yes.clone()).unwrap();
        check(Some(path.clone()), &first, url, &screen, yes.clone()).unwrap();
        assert_eq!(
            asks.load(Ordering::SeqCst),
            1,
            "the same recipients are not asked twice"
        );
        let other = created("anthropic:claude-haiku-5-5");
        let no: Rc<dyn ConsentAsker> = Rc::new(Counting(asks.clone(), false));
        let err = check(Some(path.clone()), &other, url, &screen, no).unwrap_err();
        assert!(err.contains("did not accept"), "{err}");
        assert_eq!(asks.load(Ordering::SeqCst), 2, "a new recipient asks again");
        check(Some(path.clone()), &other, url, &screen, yes).unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_names_its_company_and_asks_when_it_is_new() {
        assert_eq!(live_provider(""), LIVE_DEFAULT);
        // While Live runs, the disclosure names the company it streams to,
        // not a setting changed since.
        assert_eq!(
            shown_live_provider(Some("gemini-live:gemini-live-1"), "openai-realtime"),
            "gemini-live:gemini-live-1"
        );
        assert_eq!(shown_live_provider(None, "openai-realtime"), "openai-realtime");
        assert_eq!(
            live_provider("  openai-realtime:gpt-realtime "),
            "openai-realtime:gpt-realtime"
        );
        assert_eq!(live_provider("ollama:llava"), LIVE_DEFAULT, "not a Live model");
        let session = vec!["OpenAI".to_string()];
        assert_eq!(live_recipients(&session, LIVE_DEFAULT), ["OpenAI", "Google"]);
        assert_eq!(live_recipients(&session, "openai-realtime"), ["OpenAI"]);

        let dir = scratch("live-consent");
        let path = dir.join("client-consent.json");
        let asks = Arc::new(AtomicU32::new(0));
        let counter = |yes: bool| {
            let a = asks.clone();
            Box::new(move || {
                a.fetch_add(1, Ordering::SeqCst);
                yes
            }) as Box<dyn FnMut() -> bool>
        };
        // The session's recipients were accepted before.
        check_recipients(Some(path.clone()), &session, counter(true)).unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), 1);
        // Live with OpenAI Realtime adds no one: no question.
        check_recipients(
            Some(path.clone()),
            &live_recipients(&session, "openai-realtime"),
            counter(true),
        )
        .unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), 1);
        // Gemini Live adds Google: asked; a no keeps Live off.
        let who = live_recipients(&session, LIVE_DEFAULT);
        assert!(check_recipients(Some(path.clone()), &who, counter(false)).is_err());
        check_recipients(Some(path.clone()), &who, counter(true)).unwrap();
        check_recipients(Some(path.clone()), &who, counter(true)).unwrap();
        assert_eq!(asks.load(Ordering::SeqCst), 3, "accepted once, then not asked again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_channel_asker_waits_for_the_ui() {
        let (tx_q, rx_q) = channel();
        let (asker, answers) = channel_asker(
            Box::new(move |q| {
                tx_q.send(q).unwrap();
            }),
            Duration::from_secs(5),
        );
        let ui = std::thread::spawn(move || {
            let q: ConsentQuestion = rx_q.recv().unwrap();
            answers.send(true).unwrap();
            q
        });
        assert!(asker.ask(&["OpenAI".into()], "s"));
        let q = ui.join().unwrap();
        assert_eq!(q.recipients, ["OpenAI"]);
        let (slow, _keep) = channel_asker(Box::new(|_| {}), Duration::from_millis(30));
        assert!(!slow.ask(&[], "s"), "no answer is a no");
        assert!(FixedAnswer(true).ask(&[], ""));
        assert!(sharing_line(&CaptureChoice::App { exe: "notepad".into() }).contains("only the windows of notepad"));
    }
}
