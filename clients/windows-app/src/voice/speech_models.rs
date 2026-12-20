//! On-device speech models (F13): the brain's `speech-model
//! install|status|remove` command, run one at a time with progress and
//! Cancel, and the brain's speech arguments from settings. Ports of
//! LocalSpeechModel and SpeechModelState (FreefallCore/Protocol.swift),
//! SpeechInstall (FreefallCore/SpeechInstall.swift), SpeechModels
//! (FreefallApp/SpeechModel.swift) and BrainLaunch.Voice on the Mac.
//! Nothing is downloaded until the user picks a model; the brain checks
//! every file's SHA-256 (src/freefall/audio/local_speech.py).

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use crate::contracts::{AppSettings, SettingsChange};

/// A speech model the brain can run on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSpeechModel {
    /// The brain's --stt spec.
    pub id: &'static str,
    pub name: &'static str,
    pub size: &'static str,
    pub note: &'static str,
}

/// The models `freefall speech-model` accepts (cli.py choices).
pub const MODELS: [LocalSpeechModel; 4] = [
    LocalSpeechModel {
        id: "parakeet:v3",
        name: "Parakeet v3",
        size: "670 MB",
        note: "Recommended. Accurate and quick, 25 European languages.",
    },
    LocalSpeechModel {
        id: "canary:180m-flash",
        name: "Canary 180M Flash",
        size: "580 MB",
        note: "Fastest, but misses more words. English, French, German or Spanish.",
    },
    LocalSpeechModel {
        id: "whisper:small",
        name: "Whisper Small",
        size: "250 MB",
        note: "Smallest, 99 languages. Weak on single words.",
    },
    LocalSpeechModel {
        id: "whisper:turbo",
        name: "Whisper Turbo",
        size: "1.1 GB",
        note: "Accurate, 99 languages. Slow without a recent computer; uses up to 4 GB of memory.",
    },
];

/// The model onboarding suggests (local_speech.DEFAULT in the brain).
pub const DEFAULT_MODEL: &str = "parakeet:v3";

/// A known model, or None (cloud).
pub fn named(id: &str) -> Option<&'static LocalSpeechModel> {
    MODELS.iter().find(|m| m.id == id)
}

/// One model's state, from the tool's output.
#[derive(Debug, Clone, PartialEq)]
pub enum SpeechModelState {
    Checking,
    Unavailable,
    Missing,
    Ready,
    Downloading(f64),
    Failed(String),
}

/// One line of `speech-model install` (or a status word): "progress 0.42",
/// "ready", "missing", "unavailable", "error <why>".
pub type Progress = SpeechModelState;

pub fn parse_progress(line: &str) -> Option<Progress> {
    let line = line.trim();
    let (head, rest) = match line.split_once(' ') {
        Some((h, r)) => (h, Some(r)),
        None => (line, None),
    };
    match head {
        "unavailable" => Some(SpeechModelState::Unavailable),
        "missing" => Some(SpeechModelState::Missing),
        "ready" => Some(SpeechModelState::Ready),
        "progress" => {
            let p: f64 = rest?.trim().parse().ok()?;
            p.is_finite().then(|| SpeechModelState::Downloading(p.clamp(0.0, 1.0)))
        }
        "error" => Some(SpeechModelState::Failed(
            rest.map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or("The speech model could not be installed.")
                .to_string(),
        )),
        _ => None,
    }
}

/// A `speech-model status` line: "<spec> ready" or "<spec> missing".
pub fn parse_status(line: &str) -> Option<(&'static str, SpeechModelState)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    let m = named(parts[0])?;
    let s = parse_progress(parts[1])?;
    Some((m.id, s))
}

/// Why `speech-model remove` failed, or None when it removed the model.
pub fn removal_error(succeeded: bool, output: &[String]) -> Option<String> {
    if succeeded {
        return None;
    }
    for line in output.iter().rev() {
        if line.starts_with("error ")
            && let Some(SpeechModelState::Failed(why)) = parse_progress(line)
            && !why.is_empty()
        {
            return Some(why);
        }
    }
    Some("The speech model could not be removed.".into())
}

/// The brain arguments for an operation: `speech-model <op> <model>`.
/// Only the known operations and models pass, so a stored value can never
/// inject another flag.
pub fn speech_model_args(op: &str, model: &str) -> Vec<String> {
    let op_ok = matches!(op, "install" | "status" | "remove");
    if !op_ok {
        return Vec::new();
    }
    if op == "status" && model.is_empty() {
        return vec!["speech-model".into(), "status".into()];
    }
    match named(model) {
        Some(m) => vec!["speech-model".into(), op.into(), m.id.into()],
        None => Vec::new(),
    }
}

/// The installer as a pure state machine, one model at a time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechInstall {
    states: BTreeMap<&'static str, SpeechModelState>,
    working: Option<&'static str>,
    /// The brain's Python cannot run local speech ("unavailable").
    pub unavailable: bool,
    /// This brain lacks the local-stt extra ("needs-runtime").
    pub needs_runtime: bool,
}

impl SpeechInstall {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self, id: &str) -> SpeechModelState {
        named(id)
            .and_then(|m| self.states.get(m.id).cloned())
            .unwrap_or(SpeechModelState::Checking)
    }

    /// The model being downloaded.
    pub fn working(&self) -> Option<&'static str> {
        self.working
    }

    /// Downloaded and checked here.
    pub fn installed(&self) -> Vec<&'static str> {
        MODELS
            .iter()
            .map(|m| m.id)
            .filter(|id| self.states.get(id) == Some(&SpeechModelState::Ready))
            .collect()
    }

    /// A `speech-model status` line. The model being downloaded keeps its progress.
    pub fn status_line(&mut self, line: &str) {
        match line.trim() {
            "unavailable" => self.unavailable = true,
            "needs-runtime" => self.needs_runtime = true,
            _ => {
                if let Some((id, s)) = parse_status(line)
                    && Some(id) != self.working
                {
                    self.unavailable = false;
                    self.states.insert(id, s);
                }
            }
        }
    }

    /// Before a status run: forget the runtime flags.
    pub fn refresh_started(&mut self) {
        self.needs_runtime = false;
    }

    /// The user picked a model to download. Refused while another one is
    /// downloading, for an unknown model, or for one already here.
    pub fn begin(&mut self, id: &str) -> bool {
        let Some(m) = named(id) else { return false };
        if self.working.is_some() || self.states.get(m.id) == Some(&SpeechModelState::Ready) {
            return false;
        }
        self.working = Some(m.id);
        self.states.insert(m.id, SpeechModelState::Downloading(0.0));
        true
    }

    /// One line of install output for the model being downloaded. Progress
    /// never goes backwards.
    pub fn install_line(&mut self, line: &str) {
        let Some(id) = self.working else { return };
        let Some(s) = parse_progress(line) else { return };
        if let (SpeechModelState::Downloading(p), Some(SpeechModelState::Downloading(before))) =
            (&s, self.states.get(id))
            && p < before
        {
            return;
        }
        self.states.insert(id, s);
    }

    /// The install tool ended. Returns the model to use when it is ready.
    pub fn ended(&mut self) -> Option<&'static str> {
        let id = self.working.take()?;
        match self.states.get(id) {
            Some(SpeechModelState::Ready) => Some(id),
            Some(SpeechModelState::Failed(_)) => None,
            _ => {
                self.states
                    .insert(id, SpeechModelState::Failed("The download stopped. Try again.".into()));
                None
            }
        }
    }

    /// The user cancelled: the partial download is dropped by the brain,
    /// and the model is missing again.
    pub fn cancel(&mut self) {
        if let Some(id) = self.working.take() {
            self.states.insert(id, SpeechModelState::Missing);
        }
    }

    /// The model was removed from disk.
    pub fn removed(&mut self, id: &str) {
        if let Some(m) = named(id)
            && Some(m.id) != self.working
        {
            self.states.insert(m.id, SpeechModelState::Missing);
        }
    }

    /// 0..1 while downloading.
    pub fn progress(&self, id: &str) -> Option<f64> {
        match self.state(id) {
            SpeechModelState::Downloading(p) => Some(p),
            _ => None,
        }
    }
}

/// Runs a brain CLI command (P1's `host::brain_cli`): calls `on_line` for
/// every stdout line, stops when `cancel` is set. Returns the exit code.
pub trait CliRunner {
    fn run(&self, args: &[String], cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<i32, String>;
}

/// `speech-model status` into the state machine.
pub fn refresh(flow: &mut SpeechInstall, cli: &dyn CliRunner, cancel: &AtomicBool) -> Result<(), String> {
    flow.refresh_started();
    let args = speech_model_args("status", "");
    let code = cli.run(&args, cancel, &mut |l| flow.status_line(l))?;
    if code != 0 {
        return Err(format!("speech-model status exited with {code}"));
    }
    Ok(())
}

/// Downloads one model, feeding progress through `on_update`. Returns the
/// model to use once it is ready. A cancelled run leaves it missing.
pub fn install(
    flow: &mut SpeechInstall,
    id: &str,
    cli: &dyn CliRunner,
    cancel: &AtomicBool,
    on_update: &mut dyn FnMut(&SpeechInstall),
) -> Option<&'static str> {
    if !flow.begin(id) {
        return None;
    }
    on_update(flow);
    let args = speech_model_args("install", id);
    let _ = cli.run(&args, cancel, &mut |l| {
        flow.install_line(l);
        on_update(flow);
    });
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        flow.cancel();
        on_update(flow);
        return None;
    }
    let done = flow.ended();
    on_update(flow);
    done
}

/// Removes one model. Err carries why (files may remain; refresh after).
pub fn remove(flow: &mut SpeechInstall, id: &str, cli: &dyn CliRunner, cancel: &AtomicBool) -> Result<(), String> {
    if flow.working().is_some() {
        return Err("A speech model is downloading.".into());
    }
    let args = speech_model_args("remove", id);
    if args.is_empty() {
        return Err("Unknown speech model.".into());
    }
    let mut out = Vec::new();
    let ok = matches!(cli.run(&args, cancel, &mut |l| out.push(l.to_string())), Ok(0));
    match removal_error(ok, &out) {
        Some(why) => Err(why),
        None => {
            flow.removed(id);
            Ok(())
        }
    }
}

/// Use a downloaded model for push to talk (or "" for the cloud). The
/// brain restarts with `--stt <model>`.
pub fn use_model(s: &mut AppSettings, id: &str) -> SettingsChange {
    let id = named(id).map(|m| m.id).unwrap_or("");
    if s.speech_model == id {
        return SettingsChange::Nothing;
    }
    s.speech_model = id.to_string();
    SettingsChange::Restart
}

/// The model a settings change picks that is not downloaded yet: it is
/// downloaded first (with progress and Stop), and saved, restarting the
/// brain with `--stt`, only once it is ready (Mac: the picker installs
/// before it switches).
pub fn needs_download(old: &AppSettings, new: &AppSettings, flow: &SpeechInstall) -> Option<&'static str> {
    let m = named(&new.speech_model)?;
    (new.speech_model != old.speech_model && flow.state(m.id) != SpeechModelState::Ready).then_some(m.id)
}

/// The Settings list's label for a model, with its state here.
pub fn option_label(m: &LocalSpeechModel, state: &SpeechModelState) -> String {
    match state {
        SpeechModelState::Ready => format!("{} (downloaded)", m.name),
        SpeechModelState::Downloading(p) => format!("{} (downloading {:.0}%)", m.name, p * 100.0),
        SpeechModelState::Failed(_) => format!("{} ({}, the last download failed)", m.name, m.size),
        _ => format!("{} ({} to download)", m.name, m.size),
    }
}

/// The status line for the flow now: the download's progress, its end, or
/// why this brain cannot run speech models.
pub fn status_text(flow: &SpeechInstall) -> Option<String> {
    if let Some(id) = flow.working() {
        let name = named(id).map_or(id, |m| m.name);
        return Some(match flow.progress(id) {
            Some(p) => format!("Downloading {name}\u{2026} {:.0}%", p * 100.0),
            None => format!("Downloading {name}\u{2026}"),
        });
    }
    if flow.needs_runtime {
        return Some("This brain was installed without on-device speech (the local-stt extra).".into());
    }
    if flow.unavailable {
        return Some("On-device speech cannot run on this computer.".into());
    }
    None
}

/// What the user hears when an install ended: the model now used, or why
/// not (cancelled, failed).
pub fn ended_text(flow: &SpeechInstall, id: &str, ready: bool) -> String {
    let name = named(id).map_or(id, |m| m.name);
    if ready {
        return format!("{name} is ready. Freefall restarts the brain to use it.");
    }
    match flow.state(id) {
        SpeechModelState::Failed(why) => format!("{name} was not installed: {why}"),
        SpeechModelState::Missing => format!("The {name} download stopped."),
        _ => format!("{name} was not installed."),
    }
}

/// The whisper server the brain runs when voiceLocal is on without a model.
pub const LOCAL_STT: &str = "whisper-local";

/// Settings > Voice languages: (code, name), codes as Whisper takes them.
pub const LANGUAGES: [(&str, &str); 12] = [
    ("", "Detect automatically"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese (Brazil)"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ru", "Russian"),
];

/// The brain's `--stt` and `--stt-language` from settings (BrainLaunch.Voice):
/// a downloaded model wins; else voiceLocal runs the local whisper server.
/// Only known values pass.
pub fn stt_args(s: &AppSettings) -> (Option<String>, Option<String>) {
    let stt = match named(&s.speech_model) {
        Some(m) => Some(m.id.to_string()),
        None if s.voice_local => Some(LOCAL_STT.to_string()),
        None => None,
    };
    let lang = LANGUAGES
        .iter()
        .find(|(code, _)| !code.is_empty() && *code == s.voice_language)
        .map(|(c, _)| c.to_string());
    (stt, lang)
}

/// The voice stays on this computer (voiceLocal or a model): Live is off.
pub fn voice_kept_local(s: &AppSettings) -> bool {
    s.voice_local || named(&s.speech_model).is_some()
}

/// Why a speech-model change waits while a model is being removed.
pub const REMOVING: &str = "A speech model is being removed; try again in a moment.";

/// Settings > Remove the speech model, under way: the brain restarts
/// without the model first (it lets go of the files), then the files go.
/// While it is set, no model is downloaded, chosen or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRemoval {
    pub id: &'static str,
    pub name: &'static str,
    /// The brain request of the restart (its ticket); the files go once
    /// the brain thread answered it or a later one. None: no brain of the
    /// app's to wait for.
    pub after: Option<u64>,
    started: bool,
}

impl PendingRemoval {
    /// `before` and `after`: the brain's newest ticket before and after the
    /// settings were saved (a restart asked for one more).
    pub fn new(m: &LocalSpeechModel, before: Option<u64>, after: Option<u64>) -> Self {
        PendingRemoval {
            id: m.id,
            name: m.name,
            after: after.filter(|a| Some(*a) != before),
            started: false,
        }
    }

    /// The remove command may start now (once): nothing to wait for.
    pub fn start_now(&mut self) -> bool {
        self.start_if(self.after.is_none())
    }

    /// The brain thread answered `ticket`: the old brain has exited.
    pub fn brain_answered(&mut self, ticket: u64) -> bool {
        self.start_if(self.after.is_some_and(|t| ticket >= t))
    }

    fn start_if(&mut self, ready: bool) -> bool {
        if self.started || !ready {
            return false;
        }
        self.started = true;
        true
    }
}

/// A settings change refused while `removing`: any change of the speech
/// model (it could pick the model whose files are going).
pub fn refused_while_removing(removing: bool, old: &AppSettings, new: &AppSettings) -> Option<&'static str> {
    (removing && old.speech_model != new.speech_model).then_some(REMOVING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn progress_lines_parse() {
        assert_eq!(
            parse_progress("progress 0.42"),
            Some(SpeechModelState::Downloading(0.42))
        );
        assert_eq!(parse_progress("progress 7"), Some(SpeechModelState::Downloading(1.0)));
        assert_eq!(parse_progress("progress x"), None);
        assert_eq!(parse_progress("progress"), None);
        assert_eq!(parse_progress("ready"), Some(SpeechModelState::Ready));
        assert_eq!(parse_progress("missing\r"), Some(SpeechModelState::Missing));
        assert_eq!(parse_progress("unavailable"), Some(SpeechModelState::Unavailable));
        assert_eq!(
            parse_progress("error disk full"),
            Some(SpeechModelState::Failed("disk full".into()))
        );
        assert_eq!(
            parse_progress("error"),
            Some(SpeechModelState::Failed(
                "The speech model could not be installed.".into()
            ))
        );
        assert_eq!(parse_progress("Downloading..."), None);
        assert_eq!(
            parse_status("parakeet:v3 ready"),
            Some(("parakeet:v3", SpeechModelState::Ready))
        );
        assert_eq!(parse_status("nope:1 ready"), None);
        assert_eq!(parse_status("whisper:small"), None);
    }

    #[test]
    fn only_known_models_and_operations_make_arguments() {
        assert_eq!(
            speech_model_args("install", "whisper:small"),
            vec!["speech-model", "install", "whisper:small"]
        );
        assert_eq!(speech_model_args("status", ""), vec!["speech-model", "status"]);
        assert!(speech_model_args("install", "--evil").is_empty());
        assert!(speech_model_args("rm", "parakeet:v3").is_empty());
        assert_eq!(named(DEFAULT_MODEL).unwrap().name, "Parakeet v3");
    }

    #[test]
    fn install_flow_matches_the_mac_state_machine() {
        let mut f = SpeechInstall::new();
        assert_eq!(f.state("parakeet:v3"), SpeechModelState::Checking);
        f.status_line("needs-runtime");
        f.status_line("parakeet:v3 missing");
        f.status_line("whisper:small ready");
        assert!(f.needs_runtime);
        assert_eq!(f.installed(), vec!["whisper:small"]);
        assert!(!f.begin("whisper:small"), "already here");
        assert!(!f.begin("bogus"));
        assert!(f.begin("parakeet:v3"));
        assert!(!f.begin("whisper:turbo"), "one at a time");
        f.install_line("progress 0.5");
        f.install_line("progress 0.2");
        assert_eq!(f.progress("parakeet:v3"), Some(0.5), "never backwards");
        f.status_line("parakeet:v3 missing");
        assert_eq!(f.progress("parakeet:v3"), Some(0.5), "status does not reset a download");
        f.install_line("ready");
        assert_eq!(f.ended(), Some("parakeet:v3"));
        assert_eq!(f.ended(), None);
        // A run that stops early fails; one that says why keeps the reason.
        assert!(f.begin("whisper:turbo"));
        f.install_line("progress 0.1");
        assert_eq!(f.ended(), None);
        assert_eq!(
            f.state("whisper:turbo"),
            SpeechModelState::Failed("The download stopped. Try again.".into())
        );
        assert!(f.begin("whisper:turbo"));
        f.install_line("error no space");
        f.ended();
        assert_eq!(f.state("whisper:turbo"), SpeechModelState::Failed("no space".into()));
        // Cancel: missing again.
        assert!(f.begin("canary:180m-flash"));
        f.cancel();
        assert_eq!(f.state("canary:180m-flash"), SpeechModelState::Missing);
        f.removed("parakeet:v3");
        assert_eq!(f.state("parakeet:v3"), SpeechModelState::Missing);
        f.status_line("unavailable");
        assert!(f.unavailable);
        f.refresh_started();
        assert!(!f.needs_runtime);
    }

    #[test]
    fn removal_errors() {
        assert_eq!(removal_error(true, &[]), None);
        assert_eq!(
            removal_error(false, &["x".into(), "error files are in use".into()]),
            Some("files are in use".into())
        );
        assert_eq!(
            removal_error(false, &[]),
            Some("The speech model could not be removed.".into())
        );
    }

    struct FakeCli {
        lines: Vec<&'static str>,
        code: i32,
        calls: RefCell<Vec<Vec<String>>>,
        cancel_after: Option<usize>,
    }

    impl CliRunner for FakeCli {
        fn run(&self, args: &[String], cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> Result<i32, String> {
            self.calls.borrow_mut().push(args.to_vec());
            for (i, l) in self.lines.iter().enumerate() {
                if Some(i) == self.cancel_after {
                    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Ok(143);
                }
                on_line(l);
            }
            Ok(self.code)
        }
    }

    fn cli(lines: Vec<&'static str>, code: i32) -> FakeCli {
        FakeCli {
            lines,
            code,
            calls: RefCell::new(Vec::new()),
            cancel_after: None,
        }
    }

    #[test]
    fn a_picked_model_downloads_before_it_is_used() {
        let old = AppSettings::default();
        let mut new = old.clone();
        new.speech_model = "parakeet:v3".into();
        let mut f = SpeechInstall::new();
        assert_eq!(
            needs_download(&old, &new, &f),
            Some("parakeet:v3"),
            "not known to be here"
        );
        f.status_line("parakeet:v3 ready");
        assert_eq!(needs_download(&old, &new, &f), None, "already downloaded: used at once");
        new.speech_model.clear();
        assert_eq!(needs_download(&old, &new, &f), None, "the cloud needs nothing");
        let m = named("whisper:small").unwrap();
        assert_eq!(
            option_label(m, &SpeechModelState::Missing),
            "Whisper Small (250 MB to download)"
        );
        assert_eq!(option_label(m, &SpeechModelState::Ready), "Whisper Small (downloaded)");
        assert_eq!(
            option_label(m, &SpeechModelState::Downloading(0.42)),
            "Whisper Small (downloading 42%)"
        );
        let no = AtomicBool::new(false);
        let mut f = SpeechInstall::new();
        let c = cli(vec!["progress 0.5"], 1);
        let mut lines = vec![];
        let got = install(&mut f, "whisper:small", &c, &no, &mut |s| lines.push(status_text(s)));
        assert_eq!(got, None);
        assert_eq!(lines[1].as_deref(), Some("Downloading Whisper Small\u{2026} 50%"));
        assert!(ended_text(&f, "whisper:small", false).contains("not installed"));
        assert!(ended_text(&f, "whisper:small", true).contains("is ready"));
        f.status_line("needs-runtime");
        assert!(status_text(&f).unwrap().contains("local-stt"));
    }

    #[test]
    fn runs_the_brain_cli() {
        let mut f = SpeechInstall::new();
        let no = AtomicBool::new(false);
        let c = cli(vec!["parakeet:v3 missing", "whisper:small ready"], 0);
        refresh(&mut f, &c, &no).unwrap();
        assert_eq!(c.calls.borrow()[0], vec!["speech-model", "status"]);
        assert_eq!(f.installed(), vec!["whisper:small"]);
        assert!(refresh(&mut f, &cli(vec![], 1), &no).is_err());

        let c = cli(vec!["progress 0.10", "progress 0.90", "ready"], 0);
        let mut seen = Vec::new();
        let got = install(&mut f, "parakeet:v3", &c, &no, &mut |s| {
            seen.push(s.progress("parakeet:v3"))
        });
        assert_eq!(got, Some("parakeet:v3"));
        assert_eq!(seen[..3], [Some(0.0), Some(0.1), Some(0.9)]);
        assert_eq!(c.calls.borrow()[0], vec!["speech-model", "install", "parakeet:v3"]);

        let mut c = cli(vec!["progress 0.10", "progress 0.20"], 0);
        c.cancel_after = Some(1);
        let cancel = AtomicBool::new(false);
        assert_eq!(install(&mut f, "whisper:turbo", &c, &cancel, &mut |_| {}), None);
        assert_eq!(f.state("whisper:turbo"), SpeechModelState::Missing);

        assert!(remove(&mut f, "parakeet:v3", &cli(vec!["missing"], 0), &no).is_ok());
        assert_eq!(f.state("parakeet:v3"), SpeechModelState::Missing);
        assert_eq!(
            remove(&mut f, "whisper:small", &cli(vec!["error locked"], 1), &no),
            Err("locked".into())
        );
        assert!(remove(&mut f, "bogus", &cli(vec![], 0), &no).is_err());
    }

    #[test]
    fn settings_and_brain_arguments() {
        let mut s = AppSettings::default();
        assert_eq!(stt_args(&s), (None, None));
        assert!(!voice_kept_local(&s));
        assert_eq!(use_model(&mut s, "whisper:small"), SettingsChange::Restart);
        assert_eq!(use_model(&mut s, "whisper:small"), SettingsChange::Nothing);
        s.voice_language = "de".into();
        assert_eq!(stt_args(&s), (Some("whisper:small".into()), Some("de".into())));
        assert!(voice_kept_local(&s));
        assert_eq!(use_model(&mut s, "bogus"), SettingsChange::Restart);
        assert_eq!(s.speech_model, "");
        s.voice_local = true;
        s.voice_language = "--evil".into();
        assert_eq!(stt_args(&s), (Some(LOCAL_STT.into()), None));
        assert!(voice_kept_local(&s));
    }

    #[test]
    fn a_removal_waits_for_the_restart_and_blocks_model_changes() {
        let m = named("whisper:small").unwrap();
        // The brain restarted for the save (ticket 4 -> 5).
        let mut r = PendingRemoval::new(m, Some(4), Some(5));
        assert!(!r.start_now(), "the brain still has the files");
        assert!(!r.brain_answered(4), "an older answer");
        assert!(r.brain_answered(5));
        assert!(!r.brain_answered(6), "once");
        // A later answer also means the old brain is gone.
        let mut r = PendingRemoval::new(m, Some(4), Some(5));
        assert!(r.brain_answered(7));
        // No brain of the app's (or no restart): at once.
        assert!(PendingRemoval::new(m, None, None).start_now());
        let mut r = PendingRemoval::new(m, Some(4), Some(4));
        assert!(r.start_now());
        assert!(!r.start_now());

        let old = AppSettings::default();
        let mut picked = old.clone();
        picked.speech_model = m.id.into();
        assert_eq!(refused_while_removing(true, &old, &picked), Some(REMOVING));
        assert_eq!(refused_while_removing(false, &old, &picked), None);
        let mut other = old.clone();
        other.voice_on = !old.voice_on;
        assert_eq!(refused_while_removing(true, &old, &other), None);
    }
}
