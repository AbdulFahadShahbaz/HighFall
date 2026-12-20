//! Live (F15): the microphone streams continuously to the brain's live
//! model, which watches the screen and acts through the same safety gate.
//! A pure reducer over the user's toggle and the brain's live.state and
//! live.activity events. Mirrors AppState.setLive/endLive and the live
//! cases of ClientSession.swift on the Mac:
//! - Live is refused while the voice stays on this computer (voiceLocal or
//!   a speech model), before any audio leaves;
//! - live.state off, an interruption (barge-in) and stop flush playback;
//! - capture follows live.state.fps.

use crate::contracts::{HostCommand, LiveActivity, LiveState};
use freefall_client_core::protocol::brain::Speaker as Who;

/// What the executor (the Voice glue and the shell) does.
#[derive(Debug, Clone)]
pub enum LiveAction {
    StartMic,
    StopMic,
    Send(HostCommand),
    /// Drop queued agent voice now.
    FlushPlayback,
    /// The capture rate the brain asked for (None: back to idle cadence).
    Fps(Option<f64>),
    /// The companion shows Listening (true) or idle (false).
    Listening(bool),
    /// A plain-words problem for the companion.
    Error(String),
}

impl PartialEq for LiveAction {
    fn eq(&self, other: &Self) -> bool {
        format!("{self:?}") == format!("{other:?}")
    }
}

/// Said when Live is asked for while the voice stays on this computer.
pub const REFUSED_LOCAL: &str = "Live is off while your voice stays on this computer: it streams your voice to the live model. Turn off the on-device speech model in Settings > Voice to use Live.";

#[derive(Debug, Clone, Default)]
pub struct LiveController {
    on: bool,
    fps: Option<f64>,
    /// What live.start carried, to send again after a reconnect.
    provider: Option<String>,
    speak: bool,
}

impl LiveController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Live is running (the user turned it on and it has not ended).
    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn fps(&self) -> Option<f64> {
        self.fps
    }

    /// The provider live.start carried while Live is on: the company that
    /// actually receives the screen and the microphone. A settings change
    /// does not move it (a reconnect sends live.start with it again).
    pub fn current_provider(&self) -> Option<&str> {
        self.provider.as_deref().filter(|_| self.on)
    }

    /// The live provider the app sends ("" in settings: the brain's default).
    pub fn provider(setting: &str) -> Option<String> {
        let t = setting.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    /// The user turned Live on. `voice_kept_local`: voiceLocal or a speech
    /// model is set. `speak`: play the live model's voice (voiceOn).
    pub fn start(&mut self, provider: &str, speak: bool, voice_kept_local: bool) -> Result<Vec<LiveAction>, String> {
        if self.on {
            return Ok(Vec::new());
        }
        if voice_kept_local {
            return Err(REFUSED_LOCAL.to_string());
        }
        self.on = true;
        self.provider = Self::provider(provider);
        self.speak = speak;
        Ok(vec![
            LiveAction::StartMic,
            LiveAction::Send(HostCommand::LiveStart {
                provider: self.provider.clone(),
                speak,
            }),
            LiveAction::Listening(true),
        ])
    }

    /// The user turned Live off (or the session is closing).
    pub fn stop(&mut self) -> Vec<LiveAction> {
        if !self.on {
            return Vec::new();
        }
        self.on = false;
        self.fps = None;
        vec![
            LiveAction::StopMic,
            LiveAction::Send(HostCommand::LiveStop),
            LiveAction::FlushPlayback,
            LiveAction::Fps(None),
            LiveAction::Listening(false),
        ]
    }

    /// The microphone could not open: Live ends without a live.stop (none
    /// was started) and the user hears why.
    pub fn mic_failed(&mut self) -> Vec<LiveAction> {
        self.on = false;
        self.fps = None;
        vec![
            LiveAction::Listening(false),
            LiveAction::Error("Microphone unavailable".into()),
        ]
    }

    /// A new session was created (a reconnect). Live stays on, unless the
    /// voice now stays on this computer (`voice_local` from the brain or
    /// the settings): then it ends, with no live.stop (the new session
    /// never started it). As AppState's connected handler on the Mac.
    pub fn on_session(&mut self, voice_local: bool) -> Vec<LiveAction> {
        if !self.on {
            return Vec::new();
        }
        if voice_local {
            self.on = false;
            self.fps = None;
            return vec![
                LiveAction::StopMic,
                LiveAction::FlushPlayback,
                LiveAction::Fps(None),
                LiveAction::Listening(false),
                LiveAction::Error(REFUSED_LOCAL.into()),
            ];
        }
        vec![LiveAction::Send(HostCommand::LiveStart {
            provider: self.provider.clone(),
            speak: self.speak,
        })]
    }

    pub fn on_state(&mut self, s: &LiveState) -> Vec<LiveAction> {
        let mut out = Vec::new();
        if s.on {
            if self.fps != s.fps {
                self.fps = s.fps;
                out.push(LiveAction::Fps(s.fps));
            }
            out.push(LiveAction::Listening(self.on));
        } else {
            out.push(LiveAction::FlushPlayback);
            if self.on {
                // The brain ended Live (an error, the provider closed).
                self.on = false;
                out.push(LiveAction::StopMic);
            }
            if self.fps.take().is_some() {
                out.push(LiveAction::Fps(None));
            }
            out.push(LiveAction::Listening(false));
        }
        if let Some(e) = &s.error {
            out.push(LiveAction::Error(e.clone()));
        }
        out
    }

    /// live.activity: barge-in flushes; the user speaking shows Listening
    /// unless a task is running.
    pub fn on_activity(&mut self, a: &LiveActivity, busy: bool) -> Vec<LiveAction> {
        let mut out = Vec::new();
        if a.interrupted == Some(true) {
            out.push(LiveAction::FlushPlayback);
        }
        if a.who == Who::User && a.active && !busy && self.on {
            out.push(LiveAction::Listening(true));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(on: bool, fps: Option<f64>, error: Option<&str>) -> LiveState {
        LiveState {
            on,
            provider: Some("openai".into()),
            fps,
            audio_rate: Some(24_000),
            error: error.map(String::from),
        }
    }

    #[test]
    fn the_running_provider_is_the_one_live_started_with() {
        let mut l = LiveController::new();
        assert_eq!(l.current_provider(), None);
        l.start("gemini-live:gemini-live-1", true, false).unwrap();
        assert_eq!(l.current_provider(), Some("gemini-live:gemini-live-1"));
        // A reconnect (a settings change restarts the brain) sends the same.
        assert!(matches!(
            &l.on_session(false)[..],
            [LiveAction::Send(HostCommand::LiveStart { provider: Some(p), .. })] if p == "gemini-live:gemini-live-1"
        ));
        l.stop();
        assert_eq!(l.current_provider(), None, "off: nobody receives");
    }

    #[test]
    fn start_opens_the_mic_and_sends_live_start() {
        let mut l = LiveController::new();
        let a = l.start("  ", true, false).unwrap();
        assert_eq!(a[0], LiveAction::StartMic);
        assert!(matches!(
            &a[1],
            LiveAction::Send(HostCommand::LiveStart {
                provider: None,
                speak: true
            })
        ));
        assert!(l.is_on());
        assert!(l.start("x", true, false).unwrap().is_empty(), "already on");
        let mut l = LiveController::new();
        let a = l.start("gemini", false, false).unwrap();
        assert!(
            matches!(&a[1], LiveAction::Send(HostCommand::LiveStart { provider: Some(p), speak: false }) if p == "gemini")
        );
    }

    #[test]
    fn refused_while_the_voice_stays_local() {
        let mut l = LiveController::new();
        assert_eq!(l.start("", true, true).unwrap_err(), REFUSED_LOCAL);
        assert!(!l.is_on());
    }

    #[test]
    fn stop_flushes_and_sends_live_stop() {
        let mut l = LiveController::new();
        assert!(l.stop().is_empty());
        l.start("", false, false).unwrap();
        l.on_state(&state(true, Some(2.0), None));
        let a = l.stop();
        assert!(a.contains(&LiveAction::StopMic));
        assert!(a.iter().any(|x| matches!(x, LiveAction::Send(HostCommand::LiveStop))));
        assert!(a.contains(&LiveAction::FlushPlayback));
        assert!(a.contains(&LiveAction::Fps(None)));
        assert!(!l.is_on() && l.fps().is_none());
    }

    #[test]
    fn capture_follows_the_live_fps() {
        let mut l = LiveController::new();
        l.start("", false, false).unwrap();
        let a = l.on_state(&state(true, Some(2.0), None));
        assert_eq!(a, vec![LiveAction::Fps(Some(2.0)), LiveAction::Listening(true)]);
        assert_eq!(
            l.on_state(&state(true, Some(2.0), None)),
            vec![LiveAction::Listening(true)]
        );
        assert_eq!(l.fps(), Some(2.0));
    }

    #[test]
    fn the_brain_ending_live_flushes_and_closes_the_mic() {
        let mut l = LiveController::new();
        l.start("", false, false).unwrap();
        l.on_state(&state(true, Some(1.0), None));
        let a = l.on_state(&state(false, None, Some("live model closed")));
        assert_eq!(a[0], LiveAction::FlushPlayback);
        assert!(a.contains(&LiveAction::StopMic));
        assert!(a.contains(&LiveAction::Fps(None)));
        assert_eq!(a.last(), Some(&LiveAction::Error("live model closed".into())));
        assert!(!l.is_on());
        // Off again: only the flush and idle.
        assert_eq!(
            l.on_state(&state(false, None, None)),
            vec![LiveAction::FlushPlayback, LiveAction::Listening(false)]
        );
    }

    #[test]
    fn a_reconnect_starts_live_again_unless_the_voice_stays_local() {
        let mut l = LiveController::new();
        assert!(l.on_session(false).is_empty());
        l.start("gemini", true, false).unwrap();
        let a = l.on_session(false);
        assert!(
            matches!(&a[..], [LiveAction::Send(HostCommand::LiveStart { provider: Some(p), speak: true })] if p == "gemini")
        );
        let a = l.on_session(true);
        assert!(a.contains(&LiveAction::StopMic));
        assert!(!a.iter().any(|x| matches!(x, LiveAction::Send(_))));
        assert!(!l.is_on());
    }

    #[test]
    fn barge_in_flushes_playback() {
        let mut l = LiveController::new();
        l.start("", true, false).unwrap();
        let a = l.on_activity(
            &LiveActivity {
                who: Who::User,
                active: true,
                interrupted: Some(true),
            },
            false,
        );
        assert_eq!(a, vec![LiveAction::FlushPlayback, LiveAction::Listening(true)]);
        let a = l.on_activity(
            &LiveActivity {
                who: Who::User,
                active: true,
                interrupted: None,
            },
            true,
        );
        assert!(a.is_empty(), "busy keeps the task's state");
        let a = l.on_activity(
            &LiveActivity {
                who: Who::Agent,
                active: true,
                interrupted: Some(false),
            },
            false,
        );
        assert!(a.is_empty());
        let a = l.mic_failed();
        assert!(a.contains(&LiveAction::Error("Microphone unavailable".into())));
        assert!(!l.is_on());
    }
}
