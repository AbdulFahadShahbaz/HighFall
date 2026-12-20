//! The session API the Windows tray app drives (clients/windows-app):
//! confirmations that wait for the user, stop and resume, agent voice, the
//! microphone and the other senders, the overlay, launcher and clipboard
//! seams, and frames held back. Scripted brain in memory, fake backends.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{self, Capture, Frame, OpenResult};
use freefall_client_core::fakes::{self, FakeClipboard, FakeHandles, FakeOpener, FakeOverlay};
use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::privacy::{AxNode, CapturePlan, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, UserEvent, UserEventKind};
use freefall_client_core::session::{InputFlags, MEMORY_LIMIT, TaskActionKind, base64_decode};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);
/// A 1x1 PNG, base64.
const PNG_1X1: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, payload) = media::decode(&b).unwrap();
                (
                    "media".into(),
                    json!({"kind": kind as u8, "ts": ts, "seq": seq, "len": payload.len()}),
                )
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session_with(
    mode: Mode,
    private: bool,
    tweak: impl FnOnce(&mut ClientConfig),
) -> (Client<MemTransport>, Brain, FakeHandles, Value) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    tweak(&mut cfg);
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    (c, brain, handles, create)
}

fn session(mode: Mode) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (c, b, h, _) = session_with(mode, false, |_| {});
    (c, b, h)
}

fn frame(c: &mut Client<MemTransport>, brain: &mut Brain) -> u32 {
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect(ev::FRAME_META)["seq"].as_u64().unwrap() as u32
}

fn results(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say(ev::COMMANDS, json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect(ev::COMMAND_RESULTS)["results"].as_array().unwrap().clone()
}

#[test]
fn session_create_carries_capture_confirmations_notes_and_extra_capabilities() {
    let (_, _, _, create) = session_with(Mode::DryRun, false, |cfg| {
        cfg.extra_capabilities = vec![cap::DRAW.into(), cap::VOICE_OUT.into(), "ax.query".into()];
        cfg.confirmations = Some(false);
        cfg.app_notes = Some(true);
    });
    assert_eq!(create["capture"], "screen");
    assert_eq!(create["confirmations"], false);
    assert_eq!(create["app_notes"], true);
    assert_eq!(create["capabilities"], json!(["ax.query", "draw", "voice.out"]));
    let (_, _, _, create) = session_with(Mode::Background, true, |_| {});
    assert_eq!(create["capture"], "app");
    assert!(create.get("confirmations").is_none() && create.get("app_notes").is_none());
}

#[test]
fn an_asked_confirmation_waits_for_the_user_and_is_answered_once() {
    let (mut c, mut brain, _, _) = session_with(Mode::DryRun, false, |cfg| cfg.confirm = ConfirmPolicy::Ask);
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "k1", "cmd_id": "c9", "summary": "Delete it?", "countdown_s": 5}),
    );
    c.pump(T).unwrap();
    assert!(brain.idle(), "nothing is answered before the user");
    let p = c.pending_confirm().unwrap();
    assert_eq!(
        (p.confirm_id.as_str(), p.cmd_id.as_deref(), p.summary.as_str()),
        ("k1", Some("c9"), "Delete it?")
    );
    assert!(c.reply_confirm("other", true).is_err());
    c.reply_confirm("k1", true).unwrap();
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "k1", "approved": true})
    );
    assert!(c.pending_confirm().is_none());
    assert!(c.reply_confirm("k1", true).is_err(), "answered once");
}

#[test]
fn an_unanswered_confirmation_is_denied_at_its_deadline() {
    let (mut c, mut brain, _, _) = session_with(Mode::DryRun, false, |cfg| cfg.confirm = ConfirmPolicy::Ask);
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "k1", "summary": "Send?", "countdown_s": 0.05}),
    );
    c.pump(T).unwrap();
    let start = Instant::now();
    while c.pending_confirm().is_some() {
        c.pump(T).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "k1", "approved": false})
    );
}

#[test]
fn a_stop_or_the_end_of_the_task_denies_and_nothing_is_approved_after_a_stop() {
    let ask = |cfg: &mut ClientConfig| cfg.confirm = ConfirmPolicy::Ask;
    let request = json!({"confirm_id": "k1", "summary": "Send?", "countdown_s": 30});
    // A stop.
    let (mut c, mut brain, _, _) = session_with(Mode::DryRun, false, ask);
    brain.say(ev::CONFIRM_REQUEST, request.clone());
    c.pump(T).unwrap();
    c.user_stop().unwrap();
    assert_eq!(brain.expect(ev::CONFIRM_REPLY)["approved"], false);
    assert_eq!(brain.expect(ev::INPUT_NACK)["scope"], "escape");
    assert!(c.stopped());
    // While stopped, a new request is denied at once.
    brain.say(
        ev::CONFIRM_REQUEST,
        json!({"confirm_id": "k2", "summary": "x", "countdown_s": 30}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect(ev::CONFIRM_REPLY),
        json!({"confirm_id": "k2", "approved": false})
    );
    // The task ends.
    let (mut c, mut brain, _, _) = session_with(Mode::DryRun, false, ask);
    brain.say(ev::CONFIRM_REQUEST, request);
    c.pump(T).unwrap();
    brain.say(ev::LABEL_UPDATED, json!({"label": "Paused"}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect(ev::CONFIRM_REPLY)["approved"], false);
}

#[test]
fn user_stop_lets_go_nacks_escape_and_resume_acts_again() {
    let (mut c, mut brain, h) = session(Mode::Drive);
    let seq = frame(&mut c, &mut brain);
    let cmd = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": seq});
    let r = results(&mut brain, &mut c, json!([cmd("c1", "hold shift")]));
    assert_eq!(r[0]["ok"], true);
    c.user_stop().unwrap();
    assert_eq!(
        brain.expect(ev::INPUT_NACK),
        json!({"scope": "escape", "cmd_ids": [], "released": ["shift"]})
    );
    let r = results(&mut brain, &mut c, json!([cmd("c2", "press a")]));
    assert_eq!(r[0]["error"], "bad_command: stopped by the user");
    c.resume();
    assert!(!c.stopped());
    let r = results(&mut brain, &mut c, json!([cmd("c3", "press a")]));
    assert_eq!(r[0]["ok"], true, "{r:?}");
    assert!(h.held.borrow().is_empty());
}

#[test]
fn a_command_delivered_again_never_runs_twice_until_a_new_session() {
    let (mut c, mut brain, _) = session(Mode::DryRun);
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "say \"a\""}]));
    assert_eq!(r.len(), 1);
    brain.say(ev::COMMANDS, json!({"cmds": [{"cmd_id": "c1", "line": "say \"a\""}]}));
    c.pump(T).unwrap();
    assert!(brain.idle());
    assert!(c.log.iter().any(|l| l.contains("delivered again")));
    brain.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
    c.pump(T).unwrap();
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "say \"a\""}]));
    assert_eq!(r.len(), 1, "a new session numbers from 1 again");
}

#[test]
fn agent_voice_frames_decode_and_other_kinds_are_dropped() {
    let (mut c, mut brain, _) = session(Mode::DryRun);
    brain
        .0
        .send_binary(media::encode(MediaKind::VoiceOut, 1.0, 1, &[1, 2, 3, 4]))
        .unwrap();
    assert_eq!(c.pump(T).unwrap(), Some(BrainEvent::VoiceOut(vec![1, 2, 3, 4])));
    brain
        .0
        .send_binary(media::encode(MediaKind::ScreenFrame, 1.0, 1, b"jpeg"))
        .unwrap();
    assert_eq!(c.pump(T).unwrap(), None);
    brain.0.send_binary(vec![9, 9]).unwrap();
    assert_eq!(c.pump(T).unwrap(), None);
    assert_eq!(c.log.iter().filter(|l| l.starts_with("dropped")).count(), 2);
}

#[test]
fn microphone_frames_carry_their_own_sequence_and_the_senders_fit_the_spec() {
    let (mut c, mut brain, _) = session(Mode::DryRun);
    c.send_audio(&[0u8; 1920]).unwrap();
    c.send_audio(&[0u8; 1920]).unwrap();
    let a = brain.expect("media");
    assert_eq!(
        (a["kind"].as_u64(), a["seq"].as_u64(), a["len"].as_u64()),
        (Some(2), Some(1), Some(1920))
    );
    assert_eq!(brain.expect("media")["seq"], 2);
    c.audio_end(Some(Point { x: 3.0, y: 4.0 })).unwrap();
    assert_eq!(
        brain.expect(ev::INPUT_AUDIO_END),
        json!({"pointer": {"x": 3.0, "y": 4.0}})
    );
    c.audio_end(None).unwrap();
    assert_eq!(brain.expect(ev::INPUT_AUDIO_END), json!({}));
    c.send_input(
        "hello",
        InputFlags {
            spoken: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        brain.expect(ev::INPUT_TEXT_APPEND),
        json!({"text": "hello", "spoken": true})
    );
    c.send_input(
        "again",
        InputFlags {
            replay: true,
            pointer: Some(Point { x: 1.0, y: 2.0 }),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        brain.expect(ev::INPUT_TEXT_APPEND),
        json!({"text": "again", "replay": true, "pointer": {"x": 1.0, "y": 2.0}})
    );
    let both = InputFlags {
        replay: true,
        spoken: true,
        ..Default::default()
    };
    assert!(c.send_input("x", both).is_err());
    assert!(brain.idle(), "a refused input sends nothing");
    c.live_start(Some("openai"), false).unwrap();
    assert_eq!(
        brain.expect(ev::LIVE_START),
        json!({"provider": "openai", "speak": false})
    );
    c.live_stop().unwrap();
    assert_eq!(brain.expect(ev::LIVE_STOP), json!({}));
    c.set_memory(&"é".repeat(MEMORY_LIMIT + 10)).unwrap();
    let text = brain.expect(ev::MEMORY_SET)["text"].as_str().unwrap().to_string();
    assert_eq!(text.chars().count(), MEMORY_LIMIT);
    c.insert_answer("42").unwrap();
    assert_eq!(brain.expect(ev::ANSWER_INSERT), json!({"text": "42"}));
    c.task_action(TaskActionKind::Dismiss, "3").unwrap();
    assert_eq!(brain.expect(ev::TASK_DISMISS), json!({"task_id": 3}));
    c.task_action(TaskActionKind::Activate, "t-a").unwrap();
    assert_eq!(brain.expect(ev::TASK_ACTIVATE), json!({"task_id": "t-a"}));
    c.task_action(TaskActionKind::Finish, "3").unwrap();
    brain.expect(ev::TASK_FINISH);
    c.draw_event(&DrawEvent {
        kind: DrawKind::Cleared,
        ids: None,
        by: Some(DrawBy::User),
    })
    .unwrap();
    assert_eq!(brain.expect(ev::DRAW_EVENT), json!({"kind": "cleared", "by": "user"}));
}

#[test]
fn client_state_keeps_the_session_rules() {
    let (mut c, mut brain, _, _) = session_with(Mode::Drive, true, |_| {});
    let state = |front: &str| ClientState {
        held: vec![],
        frontmost_app: Some(front.into()),
        pointer: Point { x: 1.0, y: 2.0 },
        drive_consent: Some(false),
        ax_focus: None,
        frames_held: None,
        frames_held_since: None,
    };
    c.send_client_state(state("Mail")).unwrap();
    let s = brain.expect(ev::CLIENT_STATE);
    assert_eq!(s["frontmost_app"], Value::Null, "never another app's name");
    assert_eq!(s["drive_consent"], true, "the session's consent");
    c.send_client_state(state("FixtureApp")).unwrap();
    assert_eq!(brain.expect(ev::CLIENT_STATE)["frontmost_app"], "FixtureApp");
}

#[test]
fn frame_pixels_map_to_global_points() {
    let (mut c, mut brain, _) = session(Mode::DryRun);
    assert_eq!(c.to_global(1, 0.0, 0.0), None, "no frame yet");
    let seq = frame(&mut c, &mut brain);
    // The fake frame is 1280x800 of a 1280x800 display at the origin.
    assert_eq!(c.to_global(seq, 10.0, 20.0), Some((10.5, 20.5)));
    assert_eq!(c.to_global(seq, 1280.0, 0.0), None);
    assert_eq!(c.latest_mapping().unwrap().frame, [1280, 800]);
}

#[test]
fn draw_ink_and_point_lines_ack_noop_without_an_overlay_in_every_mode() {
    for mode in [Mode::DryRun, Mode::Guide, Mode::Drive] {
        let (mut c, mut brain, h) = session(mode);
        let seq = frame(&mut c, &mut brain);
        let r = results(
            &mut brain,
            &mut c,
            json!([
                {"cmd_id": "c1", "line": "circle 10 10 5", "frame_seq": seq},
                {"cmd_id": "c2", "line": "box 1 2 3 4 \"Save\"", "frame_seq": seq},
                {"cmd_id": "c3", "line": "point 5 5 \"here\"", "frame_seq": seq},
                {"cmd_id": "c4", "line": "clear"}
            ]),
        );
        for x in &r {
            assert_eq!(x["observed"], json!({"via": "noop"}), "{mode:?} {x}");
        }
        assert!(h.posted.borrow().is_empty());
    }
}

#[test]
fn the_overlay_shows_draw_lines_in_every_mode_guide_included() {
    let (mut c, mut brain, h, _) = session_with(Mode::Guide, true, |_| {});
    h.tree.borrow_mut().push(AxNode {
        role: "button".into(),
        title: Some("Save".into()),
        enabled: true,
        owner: Some(APP),
        rect: [100, 100, 80, 20],
        ..Default::default()
    });
    let overlay = FakeOverlay::default();
    c.set_overlay(Box::new(overlay.clone()));
    assert!(c.has_overlay());
    let seq = frame(&mut c, &mut brain);
    let table = brain.expect(ev::AX_ELEMENTS)["table"].clone();
    let r = results(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "box 1 2 3 4 \"Save\" @a keep", "frame_seq": seq, "mode": "guide"},
            {"cmd_id": "c2", "line": "arrow #1 \"here\"", "frame_seq": seq, "element": {"table": table, "n": 1}},
            {"cmd_id": "c3", "line": "point #1", "element": {"table": table, "n": 1}},
            {"cmd_id": "c4", "line": "clear"},
            {"cmd_id": "c5", "line": "box 1 2 3 4", "mode": "drive"},
            {"cmd_id": "c6", "line": "click 10 10", "frame_seq": seq}
        ]),
    );
    for x in &r[..4] {
        assert_eq!(x["observed"], json!({"via": "overlay"}), "{x}");
    }
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["ok"], false, "Guide still never acts");
    let lines = overlay.lines.borrow();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].0, "box");
    assert_eq!(lines[0].1, "box 1 2 3 4 \"Save\" @a keep");
    assert_eq!(lines[0].3, Mode::Guide);
    assert!(lines[1].2.is_some(), "the element's rect");
    assert_eq!(lines[2].0, "point");
    assert_eq!(*overlay.clears.borrow(), 1);
    drop(lines);
    *overlay.refuse.borrow_mut() = Some("draw_limit".into());
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c7", "line": "box 1 2 3 4"}]));
    assert_eq!(r[0]["error"], "draw_limit");
    assert!(h.posted.borrow().is_empty());
    assert!(c.take_overlay().is_some() && !c.has_overlay());
}

#[test]
fn copy_puts_the_brains_picture_on_the_clipboard_and_guide_refuses_it() {
    let copy = |id: &str, png: &str| json!([{"cmd_id": id, "line": "copy 1 2 30 40", "image": {"png": png}}]);
    // Dry-run reports it.
    let (mut c, mut brain, _) = session(Mode::DryRun);
    let r = results(&mut brain, &mut c, copy("c1", PNG_1X1));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "copied": "picture"}));
    // Guide refuses.
    let (mut c, mut brain, _) = session(Mode::Guide);
    let r = results(&mut brain, &mut c, copy("c1", PNG_1X1));
    assert!(r[0]["error"].as_str().unwrap().starts_with("guide_mode"));
    // Drive: through the clipboard seam; without one it is refused.
    let (mut c, mut brain, _) = session(Mode::Drive);
    let r = results(&mut brain, &mut c, copy("c1", PNG_1X1));
    assert_eq!(r[0]["error"], "bad_command: this client cannot copy pictures yet");
    let clip = FakeClipboard::default();
    c.set_clipboard(Box::new(clip.clone()));
    let r = results(&mut brain, &mut c, copy("c2", PNG_1X1));
    assert_eq!(r[0]["observed"], json!({"via": "clipboard", "copied": "picture"}));
    assert_eq!(clip.pngs.borrow()[0], base64_decode(PNG_1X1).unwrap());
    let r = results(&mut brain, &mut c, copy("c3", "bm90IGEgcG5n"));
    assert_eq!(r[0]["error"], "bad_command: copy came without a picture");
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c4", "line": "copy 1 2 30 40"}]));
    assert_eq!(r[0]["error"], "bad_command: copy came without a picture");
    assert_eq!(clip.pngs.borrow().len(), 1);
}

#[test]
fn base64_decodes_the_standard_alphabet_only() {
    assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
    assert_eq!(base64_decode("aGVs\nbG8=").unwrap(), b"hello");
    assert_eq!(base64_decode("").unwrap(), b"");
    assert!(base64_decode("aGVs*G8=").is_none());
    assert!(base64_decode("aGVsbG8=x").is_none());
}

#[test]
fn open_goes_through_the_launcher_seam() {
    let (mut c, mut brain, _) = session(Mode::Drive);
    let opener = FakeOpener::default();
    c.set_opener(Box::new(opener.clone()));
    let r = results(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "open \"Notepad\""}]),
    );
    assert_eq!(
        r[0]["observed"],
        json!({"via": "fake", "open": "app", "opened_app": "Notepad"})
    );
    assert_eq!(opener.opened.borrow()[0], ("Notepad".to_string(), false));
    *opener.answer.borrow_mut() = Some(Err("open_not_found".into()));
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c2", "line": "open \"Nope\""}]));
    assert_eq!(r[0]["error"], "open_not_found");
    // Background opens without bringing the app forward.
    let (mut c, mut brain, _, _) = session_with(Mode::Background, true, |_| {});
    let opener = FakeOpener::default();
    *opener.answer.borrow_mut() = Some(Ok(OpenResult {
        kind: "app",
        opened_app: None,
        via: "fake",
    }));
    c.set_opener(Box::new(opener.clone()));
    let r = results(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "open \"FixtureApp\""}]),
    );
    assert_eq!(r[0]["observed"], json!({"via": "fake", "open": "app"}));
    assert_eq!(opener.opened.borrow()[0], ("FixtureApp".to_string(), true));
}

#[test]
fn an_ax_only_line_refused_by_the_element_says_ax_focus_failed() {
    let (mut c, mut brain, h, _) = session_with(Mode::Background, true, |_| {});
    h.tree.borrow_mut().push(AxNode {
        role: "button".into(),
        title: Some("Go".into()),
        enabled: true,
        owner: Some(APP),
        rect: [10, 10, 40, 20],
        ..Default::default()
    });
    let seq = frame(&mut c, &mut brain);
    let table = brain.expect(ev::AX_ELEMENTS)["table"].clone();
    let r = results(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "press #1", "frame_seq": seq, "ax_only": true,
                "element": {"table": table, "n": 1}}]),
    );
    assert_eq!(r[0]["observed"]["via"], "ax-press", "the fake takes it");
    assert_eq!(backend::AX_FOCUS_FAILED, "ax_focus_failed");
}

/// Holds frames back (a password field it cannot hide), then reports no
/// change, then sends one with a changed rect.
struct ScriptedCapture {
    inner: fakes::FakeCapture,
    script: Vec<Result<Option<[f64; 4]>, String>>,
}

impl Capture for ScriptedCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let step = self.script.remove(0)?;
        let mut f = self.inner.grab(display, plan)?;
        f.changed_rect = step;
        Ok(f)
    }
}

#[test]
fn held_and_unchanged_frames_send_nothing_and_held_is_reported() {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, _) = fakes::backends(None);
    backends.capture = Box::new(ScriptedCapture {
        inner: fakes::FakeCapture::new(),
        script: vec![
            Err(format!("{}password field in view", backend::HELD_PREFIX)),
            Err(backend::UNCHANGED_PREFIX.to_string()),
            Ok(Some([1.0, 2.0, 30.4, 40.6])),
        ],
    });
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(ClientConfig::new("freefall-windows/0.3"), client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(!c.capture_once().unwrap());
    assert_eq!(c.frames_held().map(|(w, _)| w), Some("password field in view"));
    c.send_state(vec![], Point { x: 0.0, y: 0.0 }, None).unwrap();
    let s = brain.expect(ev::CLIENT_STATE);
    assert_eq!(s["frames_held"], "password field in view");
    assert!(s["frames_held_since"].is_number());
    assert!(!c.capture_once().unwrap(), "unchanged");
    assert!(brain.idle());
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(brain.expect(ev::FRAME_META)["changed_rect"], json!([1, 2, 30, 41]));
    assert!(c.frames_held().is_none(), "a frame went out again");
}

#[test]
fn feedback_events_reach_the_app_and_change_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun);
    for (kind, data) in [
        (
            ev::SAFETY_STARTED,
            json!({"cmd_id": "c1", "target": {"x": 1, "y": 2}, "frame_seq": 1}),
        ),
        (
            ev::SAFETY_FINISHED,
            json!({"cmd_id": "c1", "outcome": "block", "reason": "no"}),
        ),
        (ev::INK_DRAW, json!({"shape": "circle", "params": {"x": 1}})),
        (ev::CLOCK_REPORT, json!({"cmd_id": "c1", "inf": 3})),
        (ev::LIVE_STATE, json!({"on": true, "fps": 2})),
        (ev::LIVE_TRANSCRIPT, json!({"role": "user", "text": "hi"})),
        (ev::LIVE_ACTIVITY, json!({"who": "agent", "active": true})),
        (
            ev::TASK_UPDATED,
            json!({"task_id": 1, "state": "active", "title": "t", "notes": "n"}),
        ),
    ] {
        brain.say(kind, data);
        let e = c.pump(T).unwrap().unwrap();
        assert!(!matches!(e, BrainEvent::Other(_)), "{kind}: {e:?}");
    }
    assert!(brain.idle());
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn takeover_drops_commands_in_flight_until_the_task_pauses() {
    let (mut c, mut brain, _) = session(Mode::Drive);
    let seq = frame(&mut c, &mut brain);
    brain.say(
        ev::COMMANDS,
        json!({"cmds": [{"cmd_id": "c1", "line": "wait 500"}, {"cmd_id": "c2", "line": "click 1 1", "frame_seq": seq}]}),
    );
    c.pump(T).unwrap();
    let click = UserEvent {
        kind: UserEventKind::MouseDown,
        tag: 0,
        t: 1.0,
        at: None,
    };
    c.on_user_event(click).unwrap();
    assert_eq!(brain.expect(ev::INPUT_NACK)["scope"], "user-input");
    brain.expect(ev::COMMAND_RESULTS);
    brain.say(ev::COMMANDS, json!({"cmds": [{"cmd_id": "c3", "line": "say \"x\""}]}));
    c.pump(T).unwrap();
    assert!(brain.idle());
    brain.say(ev::LABEL_UPDATED, json!({"label": "Listening"}));
    c.pump(T).unwrap();
    let r = results(&mut brain, &mut c, json!([{"cmd_id": "c4", "line": "say \"x\""}]));
    assert_eq!(r[0]["ok"], true);
}
