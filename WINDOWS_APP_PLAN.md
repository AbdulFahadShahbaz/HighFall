FREEFALL WINDOWS TRAY APP: MERGED BUILD PLAN (crate clients/windows-app, binary freefall-app.exe)

Repo root: D:/ffw/ff. I changed no files.

== 0. CHECKED FACTS AND FIXED DECISIONS ==

I checked these in the source:

**Workspace and dependencies**
- clients/Cargo.toml has these members: protocol, core, windows, linux, brain/pycompat, brain/gate, brain/lines.
- Dependencies are pinned exactly and builds use `--locked`.
- Cargo.lock has no wry, tao, webview2, reqwest or crossbeam crates.
- Decision: the app adds **zero third-party crates**.
  - UI uses native Win32 (ComCtl32 v6 controls, TaskDialogIndirect), plus Direct2D/DirectWrite/DirectComposition for the overlay.
  - Threads talk over std::sync::mpsc. HTTP goes through WinHTTP. PNG decoding uses WIC.
  - The draw grammar comes from the existing workspace crate freefall-lines (clients/brain/lines/src/draw.rs: parse, to_frame, DrawBudget, is_any_draw_verb).
- clients/windows/Cargo.toml uses `windows = "=0.62.2"` under `[target.'cfg(windows)'.dependencies]`. The new crate uses the same version.
- I confirmed every feature name in section 4 against ~/.cargo/registry/src/*/windows-0.62.2/Cargo.toml.

**Client threading**
- `Client<T>` is **not Send**. Backends holds `Box<dyn Capture/Accessibility/Input/ProcessProbe>` and `UserMonitor = Box<dyn FnMut()>`, all without a Send bound.
- So the session worker thread must build everything itself: `win::init()` (MTA COM, and it errors on a thread already in STA), `win::find_target`, `win::backends`, `Monitor::start()`, `WsTransport` and `Client`.
- Only the HostCommand and HostEvent channels cross threads.

**ConfirmPolicy and ClientConfig**
- `ConfirmPolicy` derives Copy, Eq and Default. `ClientConfig` derives Clone and Debug and is built only through `ClientConfig::new` (the one literal is at core/src/session.rs:43).
- So `Ask` must be a unit variant with a pending slot inside `Client`, not `Ask(Sender)`.

**Stop latch**
- `on_user_event` sets `self.stopped = true` on KillAll (session.rs ~734) and nothing resets it.
- `confirm.request` is answered synchronously in `handle()` (session.rs ~428).
- `pump()` drops `Incoming::Binary` (session.rs ~401).

**Event matching**
- runner.rs matches BrainEvent only through `Some(BrainEvent::X)` arms with a fallthrough. clients/linux has no matches.
- New BrainEvent variants therefore break nothing.

**Brain launch**
- `brain::command(python, addr, token)` hardcodes `serve --host --port --only-named-hosted`, `FREEFALL_EXIT_WITH_APP=1` and the owner token.
- `ensure_with` reports through `eprintln!`, and that output is lost under `windows_subsystem="windows"`.

**Brain CLI (src/freefall/cli.py)**
- These exist: `serve --app-provider` (1554), `--stt-language` (1558), `--only-named-hosted` (1562), `speech-model` (1568), `notes --json` (1584-1586), `update` (add_update_parser, 1582) and `doctor` (1499).
- I did not verify whether `serve` takes `--stt` (`--stt` appears on run/doctor/bench at 1480/1503/1539). **UNVERIFIED for serve.**

**Pointer field**
- The brain reads `pointer` on input.text.append and input.audio.end (server/session.py 787-811).
- The schema defines `Empty` and `InputTextAppend`.
- I did not open their `additionalProperties`. The reader's claim that the schema forbids `pointer` is **unverified**, so treat the schema amendment as conditional.

**Frames and capture**
- `backend::Frame` is already JPEG, so a wrapping Capture decorator cannot mask pixels.
- Masking and the frame gate must run inside clients/windows `win/capture.rs` on the `frame::Bgra` buffer, before encoding.

**CI**
- CI runs `cargo clippy --workspace --all-targets -D warnings` and `cargo test --locked` on both Linux and Windows runners.
- So the new crate must compile and test on Linux. Pure modules are OS-neutral, and every Win32 file is `#[cfg(windows)]`.

**Client name**
- Keep `freefall_windows::CLIENT_NAME` (prefix `freefall-windows/`), so `platform_of` returns "windows". Alternatively set `cfg.platform = Some("windows")`.

**Drive mode**
- The app builds `ClientConfig` directly and never calls `runner::parse_args`.
- The CLI refusal in runner.rs stays.
- The real-desktop checklist in the `TODO(drive)` comment (runner.rs ~63) is a **release gate**, not a CI test.

== 1. FEATURES AND ACCEPTANCE CRITERIA ==

Each feature lists its source ids from the reports. Every criterion marked [T] must be an automated test that runs on any OS with fakes (core::fakes::backends plus transport::mem_pair with a scripted brain). [M] marks a manual check on a real Windows desktop.

**F01 Tray shell** (UI-01, W-TRAY, UI-27)
- Shell_NotifyIcon icon with light, dark and busy-dot variants. The tooltip reads "Screen → <company>".
- Left click toggles the command box. Right-click menu: Check for Updates, Go back to vX, Settings…, Quit.
- Single instance via a mutex. A second launch sends WM_COPYDATA, which opens the command box.
- The icon is re-added on TaskbarCreated.
- Quit stops the brain and releases held input.
- [T] Icon-state reducer (idle/busy/listening). [T] Single-instance message codec. [M] Explorer restart restores the icon.

**F02 Long-lived session host** (UI-02, UI-19, RT-01, proto-client-api, W-SESSION-LOOP, SKY-01)
- One session serves many tasks.
- Text is queued while connecting and flushed after memory.set.
- Reconnect uses exponential backoff (1, 2, 4 … 30 s) and posts a "reconnected" notice.
- NOT_OURS, ANOTHER_FREEFALL and connection-refused errors become plain-language notes.
- Changing mode or scope closes the session and opens a new one.
- [T] Scripted brain: two tasks in one session, a queued text flushed after session.created, reconnect after Closed, and a mode switch sending a fresh session.create.

**F03 Brain manager** (UI-03)
- The bundled python runs `serve --app-provider SPEC [--stt …] [--stt-language …] [--only-named-hosted]` with CREATE_NO_WINDOW in a KILL_ON_JOB_CLOSE job.
- Inherited `*_API_KEY` variables are stripped. Only vault keys are added, plus FREEFALL_OWNER_TOKEN.
- stdout and stderr go to %LOCALAPPDATA%\Freefall\Logs\brain.log, rotated .1-.3.
- The brain restarts on a provider, model, key-fingerprint or voice change. Other changes only reconnect.
- The port moves to the next free port, up to 10 tries.
- [T] change_kind table. [T] Environment builder strips keys. [T] Log rotation. [T] Fake launcher sees restart versus reconnect.

**F04 Settings store** (UI-04)
- %APPDATA%\Freefall\settings.json with Mac key names and Mac defaults, written atomically.
- Migration from disclosureAccepted to disclosureRecipients.
- The FREEFALL_PROFILE environment variable isolates the directory.
- [T] Defaults. [T] Round trip. [T] Unknown keys kept. [T] A corrupt file falls back to defaults and keeps a .bad copy.

**F05 Key vault and key check** (UI-05, RT-14)
- Credential Manager generic credentials named "Freefall/<ENV_NAME>".
- The UI never reads a key back. It shows only "Saved in Credential Manager".
- A key is checked before it is saved: a refused key is not saved, and with no answer the user may save anyway.
- [T] MemVault fake behind the SecretStore trait. [T] The key-check request builder and response classifier.

**F06 Command box** (UI-06, SKY-01, proto-answer-insert)
- Flyout anchored to the tray icon, kept inside the work area, falling back to the cursor's monitor. It closes on deactivate or Esc, and Return submits.
- Contents: status header with Retry; the "sending" line; model offer card; ask field; mode picker; Live toggle; answer card (Copy / Insert / Copy a report / Dismiss); Now card with steps, elapsed time, countdown and Stop; Recent (3) with See all; footer.
- Insert remembers the previous foreground window and sends answer.insert.
- [T] The AppModel reducer from HostEvents to the view state.

**F07 Modes and Drive** (UI-07, RT-05, W-DRIVE, SKY-05, proto-mode-switch-drive, W-BG-LIMITS, W-ELEVATION)
- Modes: Dry-run, Guide, Background and Drive.
- Background needs a picked app.
- Drive needs the Settings toggle and a one-time TaskDialog consent. It then sends session.create.drive_consent=true. Revoking it sends client.state{drive_consent:false} at once and falls back to Background.
- An elevated foreground window shows a warning.
- [T] With fakes: a drive command with consent gives FakeInput events. Without consent it is refused through check_mode. user_stop releases held keys and sends nack scope escape. A takeover in the middle of a batch sends nack user-input.
- [M] The TODO(drive) checklist.

**F08 Confirmations** (UI-08, RT-04, proto-confirm-ui, W-CONFIRM, SKY-14)
- confirm.request shows a pill (or a toast fallback) with the summary, a countdown of min(setting 1-10 s, countdown_s), and Now / Cancel.
- Timeout, stop, Esc, or a Paused/Listening label means deny.
- A "yes" counts only from non-injected input and only after the settle delay.
- The wait in ms goes into History.
- [T] Core: pending, reply, deadline deny, stop deny. [T] Pill logic: injected rejection and settle.

**F09 Disclosure and app picker** (UI-09, proto-consent-gui, W-CAPTURE-SCOPE)
- A modal lists every recipient with its jobs before the first frame. It is asked again when the recipient set grows.
- Consent shares ~/.freefall/client-consent.json with the CLI.
- The picker lists visible apps and refuses WindowsTerminal and ApplicationFrameHost with reasons.
- A display picker sets the full-screen display.
- [T] The Gate with an injected Ask closure. [T] Picker filtering.

**F10 Settings window** (UI-10, UI-24)
- Seven panes: General, Voice, Models, Safety, Shortcuts, Privacy, About.
- Every change persists and calls brainSettingsChanged.
- [T] The settings-change classifier.

**F11 Shortcuts and stop** (UI-11, RT-09, SKY-12, proto-stop-resume)
- RegisterHotKey for open and stop. Hold-to-talk uses the low-level hook chord.
- Defaults: open = Ctrl+Shift+Space; talk = Ctrl+Space, or Ctrl+Alt+Space when an IME layout is present.
- Pressing talk while a task runs stops the task.
- Conflicts ("already used by another app") and a reserved-combo table are refused.
- One Esc stops speech and clears ink. Esc twice kills.
- [T] Chord parse and display, reserved table, conflict rules. [T] Core user_stop and resume.

**F12 Microphone and push-to-talk** (UI-12, RT-08, proto-audio-in, W-MIC, SKY-02, proto-pointer-schema)
- WASAPI capture at 24 kHz mono s16 in 40 ms chunks (1920 bytes), sent as kind-2 frames with their own seq.
- input.audio.end goes out on release with the pointer, once the schema allows it.
- 120 s cap. Level meter. 2 s stall warning. Device picker with hot-plug fallback.
- The microphone privacy state is checked.
- [T] Chunker, level, watch and PTT state machine. [T] Core send_audio framing (header >BdI).

**F13 Local STT and fallback** (UI-13, RT-12, W-BRAIN-STT)
- `speech-model install|status|remove` runs with progress and Cancel. The result sets voiceLocal, speechModel and voiceLanguage and restarts the brain.
- On `error.speech_fallback`, the kept PCM (up to 120 s) is transcribed with SAPI in-process and sent as input.text.append{spoken:true}.
- [T] Progress parser. [T] Kept-audio cap. [T] Fallback flow with a fake recognizer.

**F14 Spoken replies** (UI-14, RT-10, proto-say-tts, proto-voice-out, SKY-16)
- `say` is spoken with WinRT SpeechSynthesizer (voice and rate) or the OpenAI engine through the vault key.
- Kind-3 voice_out is played through a WASAPI render ring buffer.
- Stop, Esc, talk or barge-in flushes the queue at once (generation counter).
- voice.out is advertised only while this works.
- [T] Speaker queue and generation logic. [T] Core decodes VoiceOut.

**F15 Live** (RT-11, proto-live, SKY-03)
- live.start{provider, speak} and live.stop.
- Continuous microphone. Capture fps follows live.state.fps.
- Transcripts appear in the bubble. Barge-in flushes playback.
- Disabled while voice_local is on.
- [T] Live controller reducer.

**F16 History and tasks** (UI-15, proto-tasks-history, proto-input-text-flags)
- task.updated (with notes, origin and routine) and clock.report feed a TaskBook.
- %APPDATA%\Freefall\history.json with Mac retention.
- Each step shows six clocks plus "waited" stripes.
- Replay in Dry-run sends input.text.append{replay:true}.
- Copy log.
- task.activate, task.dismiss and task.finish.
- [T] TaskBook update and retention. [T] replay/spoken exclusivity.

**F17 Memory and app notes** (UI-16, proto-memory-set)
- ~/.freefall/memory.json with an owner-only ACL.
- memory.set (at most 2000 chars) goes out after session.created and before queued text.
- Notes list/add/remove go through `notes --json`, with the 200-char limit.
- [T] Truncation and ordering. [T] notes JSON parsing.

**F18 Models** (UI-17)
- Provider and model lists. firstWorking picks among saved keys, the ChatGPT plan (codex), Ollama (127.0.0.1:11434, 1 s) and Demo.
- Model offer card.
- codex/claude/agy detection. `codex login` runs in a job with a timeout. The sign-in URL opens only on click.
- [T] firstWorking. [T] URL extraction. [T] Trusted-path rules.

**F19 Onboarding** (UI-18, RT-16)
- Pages: Agent → Share → Permissions → Voice → Practice. Resumes from onboardingStep. Skip never passes Share or Permissions.
- First look: a Demo dry run with no keys and no capture.
- The Windows permissions page covers: microphone, the capture border (GraphicsCaptureAccess borderless on Win11) and UIPI.
- [T] Flow state machine port, including the PermissionAdvance "same page" rule.

**F20 Updates** (UI-20)
- `update check|download` through the brain.
- WinVerifyTrust plus a check that the signer matches the manifest publisher.
- msiexec runs after the app exits, then relaunches the app.
- Rollback MSI kept. Never while busy. TaskDialog defaults to Later.
- [T] Busy predicate. [T] Update JSON parsing.

**F21 Open at login** (UI-21)
- HKCU Run "Freefall" = `"<exe>" --background`. StartupApproved is respected.
- [T] Value formatting and the StartupApproved byte parser.

**F22 Diagnostics report** (UI-22)
- Last 64 KB of each log, settings and status, with every key value and token pattern redacted.
- status.json is written for `doctor`.
- [T] The redaction corpus matches src/freefall/redact.py cases.

**F23 Notices** (UI-23, proto-labels-errors-ui)
- Toasts with an AUMID, falling back to a balloon.
- Error codes map to notices: missing_key and dry_run_only open the offer card; audio, audio_empty, audio_busy, insert, bad_event.
- [T] Mapping table.

**F24 Companion overlay** (RT-02, RT-03, SKY-06, SKY-13, SKY-15, proto-safety-preview)
- One per monitor: a layered, click-through, top-most D2D/DComp window.
- Eight buddy states from labels. Label pill with Stop. Say bubble.
- Flight preview on safety.started{target}; cancelled when withdrawn or blocked. A block shows its reason.
- "Paused, you took over" appears on takeover.
- Reduced motion and high contrast are respected.
- [T] Buddy state machine, flight math, frame-to-global mapping.

**F25 Own windows** (RT-06, W-OWN-WINDOWS, SKY-18)
- Every app window gets WDA_EXCLUDEFROMCAPTURE unless "Let the model see Freefall" is on. The draw layer is a separate HWND governed by draw.visible.
- Drive clicks landing on own windows are refused unless the window is click-through.
- Private-mode window lists exclude our pid.
- [T] Registry hit test.

**F26 Drawing, ink and Guide** (RT-07, proto-draw, proto-ink-draw-event, proto-legacy-ink-lines, W-DRAW, SKY-07, SKY-08)
- The full x-draw line set is acked `via overlay`.
- Limits: 24 on screen and 8 kept (draw_limit); draw_paused; draw_secure_field.
- draw.event: cleared, dismissed, moved, paused, resumed.
- Drawings follow their window or element (8 Hz UIA, EVENT_OBJECT_LOCATIONCHANGE).
- ink.draw is honoured with its TTL.
- The legacy circle/arrow/highlight/clear lines ack noop without an overlay. This fixes today's "unknown verb".
- The draw and draw.visible capabilities are sent only while the overlay is up.
- [T] Line routing in core. [T] Draw store limits and hit test.

**F27 Password masking in frames** (RT-13, W-SECURE-MASK). Privacy fix; must ship before full-screen Live or Drive.
- A focused password field is blacked out. When the state is unknown, the frame is held and frames_held is reported.
- A bounded background scan finds the others.
- [T] Decision tree. [T] Rect blackout on Bgra.

**F28 Frame gate and cadence** (RT-15, proto-capture-loop)
- 256x160 luma gate, threshold 6. changed_rect is filled. Heartbeat frames.
- Cadence: idle 1 fps, immediately after acks, live fps.
- [T] Gate. [T] Cadence.

**F29 client.state** (proto-client-state, W-CLIENT-STATE)
- Sent on change: held keys, pointer, frontmost (target or null), drive_consent, ax_focus, frames_held.
- [T] Diff logic.

**F30 Protocol completeness** (proto-decode-all-events, proto-session-create-fields, proto-ax-only, proto-ax-fields)
- Every brain example decodes to a variant other than Other.
- session.create carries capture, confirmations, app_notes and dynamic capabilities.
- ax_only is honoured (ax_focus_failed).
- AX fields help, ancestor and layer, plus ax.result.windows.
- [T] Extend clients/core/tests/spec.rs.

**F31 open "App or folder"** (proto-open-launcher, W-OPEN)
- Resolves through AppsFolder and known folders. Launches with IApplicationActivationManager or ShellExecuteExW.
- observed.open plus opened_app, or open_not_found.
- [T] Name matching.

**F32 copy → clipboard** (proto-copy-clipboard)
- The PNG goes onto the clipboard as "PNG" plus CF_DIBV5. Dry-run only plans.
- [T] Core routing with a fake clipboard.

**F33 Private-target relaunch** (RT-17)
- Rebinds to the new instance and carries the frame seq forward. Never falls back to full screen.
- [T] With fakes.

**F34 Keys coverage** (W-KEYS)
- F13-F24, numpad, media keys, apps key. AltGr characters through KEYEVENTF_UNICODE.
- [T] keys.rs tables.

**F35 MSI packaging** (UI-25, W-PACKAGING)
- freefall-app.exe in bin\. The Start shortcut targets it, with the AUMID and an icon. "Freefall (terminal)" keeps freefall.cmd.
- CloseApplication / RestartManager. Optional launch on the exit dialog.
- check-msi scripts are updated. The app is signed when a certificate is available.

**F36 Self-test and screenshots** (UI-26)
- `--self-test DIR` uses an isolated profile, no vault, fake capture, the demo provider and a free port, and writes result.json.
- `--shot NAME` uses PrintWindow(PW_RENDERFULLCONTENT).
- A CI step runs the self-test on the Windows runner.

**F37 No media persistence** (SKY-18)
- Mic, TTS and frame buffers stay in memory only.
- WerSetFlags keeps dumps minimal.
- [T] A test greps the crate for fs writes of media.

**Phase 3, needing new brain behaviour** (INTEGRATOR, after parity):
- F38 Routines (proto-routines).
- F39 SKY-10 `style` capability and line, plus session.create.overlay_style.
- F40 SKY-11 pointer glide in Drive (eased MouseMove steps in core plan.rs, with poll_user between steps).
- F41 SKY-17 speed tier (session.create.speed default|fastest).

Out of scope: W-BRAIN-WIN. It touches only the brain's local `freefall run` path.

== 2. WORK PACKAGES (strictly disjoint file ownership) ==

All paths below are under clients/. "app/" means clients/windows-app/src/. Each package owns a pure, OS-neutral part (logic plus tests) and a `#[cfg(windows)]` part. Packages may call each other's public API but never edit each other's files.

**Order:**
1. P0 phase A: skeleton, contracts.rs, core and protocol API. This is the critical path.
2. P1-P7 in parallel against contracts.rs and the new core API.
3. P0 phase B: wiring, packaging, CI.
4. P0 phase C: Skydive extras.

-------------------------------------------------
**P0 INTEGRATOR** (owns every edited existing file, plus the crate skeleton)

New files owned:
- windows-app/Cargo.toml
- windows-app/build.rs: on an msvc target only, emits `cargo:rustc-link-arg-bin=freefall-app=/MANIFEST:EMBED` and `/MANIFESTINPUT:<dir>/app.manifest`. No resource compiler and no new crate.
- windows-app/app.manifest: ComCtl32 v6, PerMonitorV2, asInvoker, supportedOS Win10/11.
- windows-app/assets/{tray-light.ico, tray-dark.ico, tray-busy-light.ico, tray-busy-dark.ico, app.ico}: loaded through include_bytes! plus CreateIconFromResourceEx.
- app/lib.rs: every `pub mod` line.
- app/main.rs: `#![windows_subsystem="windows"]`. Parses args (--background, --self-test, --shot), builds the AppContext, runs the UI loop.
- app/contracts.rs (below).
- app/context.rs: `pub struct AppContext { settings, vault, host, brain, model, overlay, voice, … }`, wired in phase B.

All edits to existing files are listed in section 3.

app/contracts.rs, the agreed interface (pure, Send where noted):
```rust
pub use freefall_client_core::protocol::{Mode, brain::{SafetyEvent, ClockReport, InkDraw, LiveState, LiveTranscript, LiveActivity}};
#[derive(Clone,Debug,PartialEq)] pub enum CaptureChoice { WholeScreen{display:u32}, App{exe:String} }
#[derive(Clone,Debug,Default,PartialEq)] pub struct Features { pub draw:bool, pub draw_visible:bool, pub live:bool, pub voice_out:bool, pub routines:bool }
#[derive(Clone,Debug)] pub struct SessionSpec { pub brain_url:String, pub owner_token:Option<String>, pub mode:Mode, pub drive_consent:bool,
  pub capture:CaptureChoice, pub confirmations:bool, pub confirm_cap_s:u32, pub include_own_windows:bool, pub app_notes:bool,
  pub features:Features, pub memory:Option<String> }
#[derive(Clone,Copy,Debug,PartialEq)] pub enum TaskActionKind { Activate, Dismiss, Finish }
#[derive(Clone,Copy,Debug,PartialEq)] pub enum ConfirmSource { Click, Key, Accessibility, Timeout, Stop }
#[derive(Clone,Debug)] pub enum HostCommand {
  Connect(SessionSpec), Disconnect, SendText{text:String, replay:bool, spoken:bool, pointer:Option<(f64,f64)>},
  Stop, ConfirmReply{confirm_id:String, approved:bool, source:ConfirmSource},
  TaskAction{kind:TaskActionKind, task_id:String}, AudioChunk(Vec<u8>), AudioEnd{pointer:Option<(f64,f64)>},
  LiveStart{provider:Option<String>, speak:bool}, LiveStop, SetMemory(String), InsertAnswer(String),
  DrawEvent{kind:String, ids:Vec<String>, by_user:bool}, SetDriveConsent(bool), Shutdown }
#[derive(Clone,Debug,PartialEq)] pub enum ConnStatus { Off, Connecting, Ready, Unreachable(String) }
#[derive(Clone,Debug)] pub struct SessionInfo { pub provider:Option<String>, pub decider:Option<String>, pub stt:Option<String>, pub voice_local:bool, pub routines:bool }
#[derive(Clone,Debug)] pub struct ConfirmPrompt { pub confirm_id:String, pub cmd_id:Option<String>, pub summary:String, pub countdown_s:u32 }
#[derive(Clone,Debug)] pub struct TaskUpdate { pub task_id:String, pub state:String, pub title:String, pub notes:Vec<String>, pub origin:Option<String> }
#[derive(Clone,Debug)] pub struct GlobalPoint { pub x:f64, pub y:f64 }   // physical virtual-screen px
#[derive(Clone,Debug)] pub enum DrawOp { Add{id:Option<String>, verb:String, args:serde_json::Value, rect:[f64;4], keep:bool, anchor:Option<Anchor>}, Erase{ids:Vec<String>, rect:Option<[f64;4]>}, Clear, Point{at:GlobalPoint, label:Option<String>, hold_ms:u32}, Ink{shape:String, rect:[f64;4], color:String, ttl_ms:u32} }
#[derive(Clone,Debug)] pub struct Anchor { pub hwnd:isize, pub element_runtime_id:Option<Vec<i32>> }
#[derive(Clone,Debug)] pub enum HostEvent {
  Status(ConnStatus), Created(SessionInfo), Label{label:String, detail:Option<String>}, Say(String),
  Task(TaskUpdate), Clock(ClockReport), Confirm(ConfirmPrompt), ConfirmClosed{confirm_id:String, approved:bool, waited_ms:u64},
  SafetyStarted{cmd_id:String, target:Option<GlobalPoint>}, SafetyFinished{cmd_id:String, outcome:Option<String>, reason:Option<String>, withdrawn:bool},
  Draw(DrawOp), Live(LiveState), Transcript(LiveTranscript), Activity(LiveActivity), VoicePcm(Vec<u8>),
  Error{code:String, message:String, speech_fallback:bool}, Stopped{by_user:bool}, TookOver, Notice(String) }
pub trait UiSink: Send { fn post(&self, e: HostEvent); }          // win: queue + PostMessageW(tray, WM_APP_HOST); tests: mpsc
pub trait Clock: Send { fn now_ms(&self) -> u64; }
pub trait SecretStore: Send + Sync { fn get(&self, account:&str)->Option<String>; fn set(&self, account:&str, v:&str)->Result<(),String>;
  fn delete(&self, account:&str)->Result<(),String>; fn accounts(&self)->Vec<String>; }
#[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,serde::Serialize,serde::Deserialize)] pub struct Chord { pub ctrl:bool, pub alt:bool, pub shift:bool, pub win:bool, pub vk:u32 }
#[derive(Clone,Debug,serde::Serialize,serde::Deserialize)] #[serde(rename_all="camelCase", default)]
pub struct AppSettings { /* mode, brainURL(brain_url), provider, model, providerPickedForMe, driveConsent, confirmRisky, countdown,
  showBuddy, followCursor, speed, seeFreefall, drawingOn, drawingsVisible, cursorSpeed, onboarded, onboardingStep, captureMode,
  privateApp, display, autoStartBrain, updateDailyCheck, voiceLocal, voiceLanguage, pointerTolerance, voiceOn, voiceEngine,
  voiceName, voiceRate, speechModel, liveProvider, companion: Companion{talk:Option<Chord>, stop:Option<Chord>, open:Option<Chord>, microphoneId:Option<String>, memoryEnabled:bool} } */ }
#[derive(Clone,Copy,Debug,PartialEq)] pub enum SettingsChange { Nothing, Reconnect, Restart }
```
(Default for AppSettings is implemented in P2's settings.rs through `impl Default`. contracts.rs declares the struct only.)

-------------------------------------------------
**P1 HOST: session worker, brain manager, subprocess runner**

Owned: app/host/{mod.rs, worker.rs, factory.rs, win_factory.rs, cadence.rs, reconnect.rs, state_poll.rs, win_state.rs, brain_manager.rs, env.rs, logs.rs, subproc.rs, win_job.rs, consent_bridge.rs}

Public API:
```rust
pub trait SessionFactory: Send + 'static { type T: Transport; fn open(&mut self, spec:&SessionSpec, ask: consent::Ask) -> Result<Client<Self::T>, String>; }
pub struct Host { /* Sender<HostCommand>, JoinHandle */ }
impl Host { pub fn spawn<F: SessionFactory>(f:F, sink:Box<dyn UiSink>, clock:Box<dyn Clock>, consent: Box<dyn ConsentAsker>) -> Host;
            pub fn send(&self, c:HostCommand); pub fn shutdown(self); }
pub trait ConsentAsker: Send { fn ask(&self, recipients:&[String], sharing:&str) -> bool; }   // blocks worker; UI answers via channel
pub struct WinFactory { pub overlay: Option<Box<dyn Fn()->Box<dyn core::session::Overlay> + Send>>, … }   // cfg(windows): win::init once, find_target, win::backends, Monitor, WsTransport
pub struct Cadence; impl Cadence { pub fn next_capture(&mut self, now_ms:u64, task_active:bool, live_fps:Option<f64>, just_acked:bool)->bool }
pub struct Backoff; impl Backoff { pub fn new()->Self; pub fn next(&mut self)->Duration; pub fn reset(&mut self) }
pub fn plain_reason(err:&str) -> String;
pub fn diff_state(prev:&Option<ClientState>, next:ClientState) -> Option<ClientState>;
pub struct BrainSpec { pub url:String, pub app_provider:Option<String>, pub stt:Option<String>, pub stt_language:Option<String>, pub key_accounts:Vec<String> }
pub fn change_kind(old:&BrainSpec, new:&BrainSpec, old_fp:u64, new_fp:u64) -> SettingsChange;
pub fn child_env(inherited: impl Iterator<Item=(String,String)>, keys:&[(String,String)], token:&str) -> Vec<(String,String)>;
pub struct BrainManager { … } impl BrainManager { pub fn new(exe:PathBuf, vault:Arc<dyn SecretStore>, log_dir:PathBuf)->Self;
  pub fn ensure(&mut self, spec:&BrainSpec) -> Result<(String /*url*/, Option<String> /*token*/, Vec<String> /*notes*/), String>; pub fn stop(&mut self); }
pub struct RotatingLog; impl RotatingLog { pub fn open(path:PathBuf, max:u64, keep:u8)->io::Result<Self>; pub fn write_line(&mut self, l:&str) }
pub struct Cancel(Arc<AtomicBool>);
pub fn brain_cli(exe:&Path, args:&[&str], env:&[(String,String)], cancel:&Cancel, on_line:&mut dyn FnMut(&str)) -> Result<i32,String>;   // speech-model / notes / update / doctor
```
- The worker loop does, in order: try_recv commands; `client.poll_user()`; `client.pump(50ms)`; map BrainEvent to HostEvent; forward the pending confirm; run the cadence capture; run the state poll.
- On Created it sends memory and then flushes queued text.
- On Closed it applies backoff and reconnects.
- It maps safety-target frame pixels with `Client::to_global`.

Existing APIs called:
- freefall_windows::{brain::{bundled_python, command_with, listening, ensure_quiet}, win::{init, find_target, backends, monitor::Monitor}, CLIENT_NAME}
- core::{session::Client + the new methods, transport::WsTransport, consent::{Gate, default_path}, disclosure::{recipients, brain_recipient, line}, owner::{random_hex, place}}

Tests (fakes, any OS):
- Scripted brain over mem_pair: multi-task session, queue flush ordering (memory.set before text), confirm round trip through the host, reconnect after Closed, Stop sends nack escape and then resumes on the next SendText, a mode switch reconnects.
- Cadence table. Backoff. change_kind table. child_env strips `*_API_KEY`. Log rotation in a temp dir. brain_cli against a fake python script.

Windows APIs:
- CreateJobObjectW, SetInformationJobObject (JOBOBJECT_EXTENDED_LIMIT_INFORMATION, KILL_ON_JOB_CLOSE), AssignProcessToJobObject, TerminateJobObject.
- CREATE_NO_WINDOW through std CommandExt::creation_flags.
- GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId.
- UIA GetFocusedElement for ax_focus.
- PostMessageW.

-------------------------------------------------
**P2 STORE: settings, vault, history, memory, models, report, login item**

Owned: app/store/{mod.rs, paths.rs, settings.rs, vault.rs, win_vault.rs, keycheck.rs, win_http.rs, history.rs, memory.rs, notes.rs, models.rs, agent_cli.rs, redact.rs, report.rs, login_item.rs, win_acl.rs}

Public API:
```rust
pub struct Paths { pub settings:PathBuf, pub history:PathBuf, pub logs:PathBuf, pub updates:PathBuf, pub status:PathBuf, pub memory:PathBuf }
pub fn paths() -> Paths;                      // FREEFALL_PROFILE override; win: SHGetKnownFolderPath(FOLDERID_RoamingAppData/LocalAppData/Profile)
impl Default for AppSettings; pub fn load(p:&Path)->AppSettings; pub fn save(p:&Path, s:&AppSettings)->Result<(),String>;  // temp + MoveFileExW(REPLACE_EXISTING)
pub fn classify(old:&AppSettings, new:&AppSettings) -> SettingsChange;
pub struct MemVault; pub struct CredVault;    // impl SecretStore; target "Freefall/<ENV>", CRED_TYPE_GENERIC, CRED_PERSIST_LOCAL_MACHINE
pub fn key_fingerprint(store:&dyn SecretStore, accounts:&[String]) -> u64;
pub enum KeyVerdict { Good, Refused(String), NoAnswer }
pub fn check_key(provider:&str, key:&str, base_url:Option<&str>, http:&dyn Http) -> KeyVerdict;   // port of FreefallCore/KeyCheck.swift
pub trait Http { fn get(&self, url:&str, headers:&[(&str,&str)], timeout:Duration) -> Result<(u16,String),String>; }  // WinHttp impl, WINHTTP_ACCESS_TYPE_NO_PROXY for loopback
pub struct TaskBook { … } impl TaskBook { pub fn load(p:&Path)->Self; pub fn on_task(&mut self, u:&TaskUpdate, now_ms:u64); pub fn on_clock(&mut self, c:&ClockReport);
  pub fn on_confirm_waited(&mut self, cmd_id:&str, ms:u64); pub fn recent(&self, n:usize)->Vec<&TaskRecord>; pub fn by_day(&self)->Vec<(String,Vec<&TaskRecord>)>; pub fn copy_log(&self, id:&str)->String; pub fn save(&self)->Result<(),String> }
pub struct TaskRecord { pub id:String, pub title:String, pub state:String, pub started_ms:u64, pub steps:Vec<StepRecord>, pub origin:Option<String> }
pub struct StepRecord { pub cmd_id:String, pub see:u32, pub send:u32, pub think:u32, pub act:u32, pub app:u32, pub check:u32, pub waited_ms:u64 }
pub struct MemoryStore; impl MemoryStore { pub fn load(p:&Path)->Self; pub fn text(&self)->String /* ≤2000 chars */; pub fn remember(&mut self, r:&TaskRecord); pub fn clear(&mut self) }
pub fn notes_args(op:NotesOp) -> Vec<String>; pub fn parse_notes(json:&str) -> Result<Vec<(String,String)>,String>;
pub fn providers() -> &'static [ProviderInfo]; pub fn key_accounts(provider:&str, live:Option<&str>) -> Vec<String>;
pub fn first_working(saved:&[String], codex_ok:bool, ollama_ok:bool) -> ModelChoice;
pub fn find_agent_cli(name:&str) -> Option<PathBuf>; pub fn extract_login_url(out:&str) -> Option<String>;
pub fn redact(text:&str, secrets:&[String]) -> String; pub fn diagnostic_report(p:&Paths, s:&AppSettings, status:&str, secrets:&[String]) -> String;
pub fn login_item_enabled() -> Result<bool,String>; pub fn set_login_item(on:bool, exe:&Path) -> Result<(),String>; pub fn startup_approved_disabled(bytes:&[u8]) -> bool;
```
Existing APIs called: none from core beyond the protocol types. `regex` (workspace) for redaction.

Tests:
- Settings defaults, round trip, migration, corrupt-file fallback.
- MemVault. Key-check request builder and response classifier (fake Http).
- TaskBook update, retention, by_day and six clocks.
- Memory truncation and user-origin-only.
- Notes parsing. first_working. URL extraction.
- Redaction corpus copied from tests of src/freefall/redact.py.
- StartupApproved parser.

Windows APIs:
- CredWriteW, CredReadW, CredFree, CredDeleteW, CredEnumerateW.
- SHGetKnownFolderPath. MoveFileExW.
- RegOpenKeyExW, RegSetValueExW, RegDeleteValueW, RegQueryValueExW.
- WinHttpOpen, Connect, OpenRequest, SendRequest, ReceiveResponse, ReadData.
- SetNamedSecurityInfoW with a user-SID-only DACL (memory.json).
- SearchPathW for codex.cmd under %APPDATA%\npm.

-------------------------------------------------
**P3 SHELL: tray, command box, app model, hotkeys, notices, theme, UI kit**

Owned: app/shell/{mod.rs, app_model.rs, tray.rs, icons.rs, single_instance.rs, command_box.rs, ui_kit.rs, clipboard.rs, hotkeys.rs, shortcuts.rs, notify.rs, notices.rs, theme.rs, ui_sink.rs}

Public API:
```rust
pub struct AppModel { pub status:ConnStatus, pub label:Option<(String,Option<String>)>, pub answer:Option<String>, pub now:Option<NowCard>, pub offer:Option<ModelOffer>, pub problem:Option<String>, pub listening:bool, pub busy:bool, … }
impl AppModel { pub fn apply(&mut self, e:&HostEvent, now_ms:u64) -> Vec<Effect>; pub fn tray_state(&self) -> TrayState; pub fn tooltip(&self, recipients:&[String]) -> String; pub fn is_busy(&self)->bool }
pub enum Effect { Speak(String), ShowConfirm(ConfirmPrompt), Notice(String), Flush, RecordWait{cmd_id:String, ms:u64} }
pub enum TrayState { Idle, Busy, Listening }
pub fn notice_for_error(code:&str, message:&str) -> Option<String>;
pub struct Tray; impl Tray { pub fn create(hwnd:HWND, s:TrayState, dark:bool)->Result<Self,String>; pub fn update(&mut self, s:TrayState, tip:&str); pub fn readd(&mut self); pub fn anchor_rect(&self)->Option<RECT> }
pub fn acquire_single_instance(forward_args:&[String]) -> Option<InstanceGuard>;   // None: forwarded to the running instance
pub struct CommandBox; impl CommandBox { pub fn toggle(&mut self, model:&AppModel, anchor:Option<RECT>); pub fn refresh(&mut self, model:&AppModel) }
pub fn popup_position(anchor:Option<[i32;4]>, size:[i32;2], work:[i32;4], cursor:[i32;2]) -> [i32;2];
pub mod ui_kit { pub fn dpi_scale(hwnd)->f32; pub fn font(…); pub fn button/edit/checkbox/combo/trackbar/label/listview(…)->HWND; pub fn apply_dark(hwnd, dark:bool); pub fn exclude_from_capture(hwnd, see:bool) }   // used by P4/P7
pub fn copy_text(s:&str) -> Result<(),String>;
pub struct Hotkeys; impl Hotkeys { pub fn register(hwnd:HWND, open:Option<Chord>, stop:Option<Chord>) -> Vec<(HotkeyId,Result<(),String>)> }
pub fn parse_chord(s:&str)->Option<Chord>; pub fn display(c:&Chord)->String; pub fn reserved(c:&Chord)->Option<&'static str>; pub fn conflict(talk:&Chord, open:&Chord, stop:Option<&Chord>)->Option<String>;
pub fn default_talk(has_ime:bool) -> Chord;
pub fn toast(title:&str, body:&str) -> Result<(),String>;   // fallback balloon NIF_INFO
pub fn is_dark_taskbar()->bool; pub fn apps_dark()->bool; pub fn high_contrast()->bool; pub fn reduce_motion()->bool;
pub struct WinUiSink;   // impl UiSink: Mutex<VecDeque<HostEvent>> + PostMessageW(WM_APP+1)
```
Existing APIs called: core protocol types only. P2 (TaskBook::recent, AppSettings) and P1 (Host::send).

Tests:
- AppModel reducer (label → busy; say → answer; task → Now card; error → offer card; confirm → effect; Paused clears Now).
- popup_position (tray at bottom, top or left; overflow).
- Chord parse, display, reserved and conflicts. notice_for_error table. Tooltip text. Single-instance message codec.

Windows APIs:
- Shell_NotifyIconW (NOTIFYICON_VERSION_4, NIM_ADD/MODIFY/SETVERSION, NIF_INFO), Shell_NotifyIconGetRect, RegisterWindowMessageW("TaskbarCreated").
- TrackPopupMenuEx, SetForegroundWindow.
- CreateMutexW, FindWindowW, WM_COPYDATA.
- CreateWindowExW (WS_POPUP, WS_EX_TOOLWINDOW|TOPMOST), CalculatePopupWindowPosition, MonitorFromRect, GetMonitorInfoW.
- DwmSetWindowAttribute (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE). SetWindowDisplayAffinity.
- RegisterHotKey (MOD_NOREPEAT), GetKeyNameTextW, GetKeyboardLayoutList, ImmGetDefaultIMEWnd.
- OpenClipboard, EmptyClipboard, SetClipboardData(CF_UNICODETEXT).
- ToastNotificationManager.CreateToastNotifierWithId, XmlDocument, SetCurrentProcessExplicitAppUserModelID.
- SystemParametersInfoW (SPI_GETHIGHCONTRAST, SPI_GETCLIENTAREAANIMATION), the registry Personalize keys, WM_SETTINGCHANGE.

-------------------------------------------------
**P4 PAGES: settings, history, onboarding, disclosure, app picker, drive consent**

Owned: app/pages/{mod.rs, settings_window.rs, settings_panes.rs, history_window.rs, onboarding.rs, onboarding_window.rs, disclosure.rs, app_picker.rs, drive_consent.rs, permissions.rs}

Public API:
```rust
pub fn open_settings(parent:HWND, pane:Pane, ctx:&AppContextRef);   // Pane::{General,Voice,Models,Safety,Shortcuts,Privacy,About}
pub fn open_history(parent:HWND, book:&TaskBook, on_replay:Box<dyn Fn(String)>);
pub enum Step { Agent, Share, Permissions, Voice, Practice, Done }
pub struct OnboardingFlow; impl OnboardingFlow { pub fn resume(saved:Option<&str>)->Self; pub fn next(&mut self, gates:&Gates)->Step; pub fn skip(&mut self, gates:&Gates)->Step; pub fn first_look_allowed(&self)->bool; pub fn advance_if_on(&mut self, scheduled_on:Step) -> bool }
pub fn ask_disclosure(parent:HWND, recipients:&[String], sharing:&str) -> DisclosureAnswer;   // Understand | UsePrivate | Cancel
pub struct AppEntry { pub exe:String, pub title:String, pub pid:u32, pub refusal:Option<String> }
pub fn shareable_apps(raw:&[AppEntry], own_pid:u32) -> Vec<AppEntry>;  pub fn pick_app(parent:HWND, apps:&[AppEntry]) -> Option<String>;
pub fn ask_drive_consent(parent:HWND, target:Option<&str>) -> bool;   // TaskDialogIndirect, explicit "Allow Drive"
pub struct PermissionStatus { pub mic:MicAccess, pub borderless_capture:Option<bool>, pub elevated_foreground:bool }
pub fn permission_status() -> PermissionStatus;
```
Existing APIs called:
- freefall_windows::winlist::shareable_windows (new, P0), win::probe.
- core::disclosure::{recipients, line}.
- P2 (settings, vault, models, notes, login_item, report). P3 ui_kit and shortcuts. P6 device list and speech-model installer. P1 brain_cli.

Tests:
- OnboardingFlow, a port of FreefallCore/Onboarding.swift: Skip never passes Share or Permissions, resume, the advance_if_on rule, first-look gating.
- shareable_apps filtering and refusals.
- Settings-pane binding table (each control maps to the right AppSettings field and SettingsChange).

Windows APIs:
- CreateWindowExW with ComCtl32 v6 controls (SysListView32 with LVM_ENABLEGROUPVIEW for History, msctls_trackbar32, combo boxes).
- TaskDialogIndirect.
- SHGetFileInfoW for app icons.
- GraphicsCaptureAccess.RequestAccessAsync(Borderless) (WinRT Graphics_Capture, already enabled).
- OpenProcessToken plus GetTokenInformation(TokenElevation).
- ShellExecuteW("ms-settings:privacy-microphone").

-------------------------------------------------
**P5 OVERLAY: companion, flight, confirm pill, own windows, drawing**

Owned:
- app/overlay/{mod.rs, buddy.rs, flight.rs, confirm_logic.rs, draw_store.rs, hit_test.rs, draw_gate.rs, window.rs, render.rs, pill.rs, track.rs}
- clients/windows/src/own_windows.rs (new)
- clients/windows/src/injected.rs (new)

Public API:
```rust
pub enum BuddyState { Idle, Listening, Thinking, Working, Waiting, Paused, Error, Done }
pub struct BuddyModel; impl BuddyModel { pub fn on_label(&mut self, l:&str, mic_open:bool); pub fn say(&mut self, t:&str, now_ms:u64); pub fn fly_to(&mut self, p:GlobalPoint, now_ms:u64); pub fn preview(&mut self, p:GlobalPoint); pub fn cancel_preview(&mut self); pub fn tick(&mut self, now_ms:u64, cursor:GlobalPoint) -> Frame2D }
pub fn flight_path(from:(f64,f64), to:(f64,f64), t:f64) -> (f64,f64,f64 /*tilt*/);  pub fn flight_ms(dist:f64, speed_factor:f64)->u32;
pub struct ConfirmLogic; impl ConfirmLogic { pub fn new(p:&ConfirmPrompt, cap_s:u32, now_ms:u64)->Self; pub fn on_input(&mut self, approve:bool, injected:bool, now_ms:u64)->Option<bool>; pub fn tick(&mut self, now_ms:u64)->Option<bool /*false on timeout*/> ; pub fn remaining_s(&self, now_ms:u64)->u32 }
pub struct DrawStore; impl DrawStore { pub fn apply(&mut self, op:DrawOp, now_ms:u64) -> Result<(),String /*draw_limit*/>; pub fn clear(&mut self)->Vec<String>; pub fn hit(&self, p:(f64,f64)) -> Option<String>; pub fn moved(&mut self, hwnd:isize, dx:f64, dy:f64)->Vec<String> }
pub struct DrawGate;   // impl core::session::Overlay (Send). Validates with freefall_lines::draw::{parse,to_frame,DrawBudget}, enforces 24/8, paused, secure-field (closure), posts HostEvent::Draw via UiSink, returns "overlay"
pub struct Overlay; impl Overlay { pub fn create_per_monitor(sink:Box<dyn Fn(HostCommand)>) -> Result<Self,String>; pub fn on_host_event(&mut self, e:&HostEvent); pub fn set_visible_to_capture(&mut self, companion:bool, drawings:bool); pub fn set_style(&mut self, s:&OverlayPrefs) }
// clients/windows/src/own_windows.rs
pub fn register(hwnd:isize, click_through:bool); pub fn unregister(hwnd:isize); pub fn set_taking_clicks(source:&str, rects:Vec<[i32;4]>);
pub fn blocks_click(hwnd_at_point:isize, pt:(i32,i32)) -> Option<bool /*Some(true)=refuse, Some(false)=treat transparent*/>; pub fn own_pid() -> u32;
// clients/windows/src/injected.rs
pub fn mark_acting(now_ms:u64); pub fn recently_acting(now_ms:u64, grace_ms:u64) -> bool;
```
Existing APIs called: core::plan::Mapping (to_global), freefall_lines::draw, freefall_windows::uia (rect re-read, IsPassword), the P3 theme and reduce_motion.

Tests:
- Buddy label mapping ("Listening" only while the mic is open).
- Flight endpoints, upward arc and monotonic time.
- ConfirmLogic: injected yes ignored, yes inside the settle window ignored, no always counts, timeout → false, cap = min(cap, countdown_s).
- DrawStore limits (24/8, oldest unkept first), erase by @id or rect, hit-band 12 px.
- DrawGate: legacy lines, unknown verb, paused, secure field.
- own_windows blocks_click table. injected window.

Windows APIs:
- CreateWindowExW with WS_EX_LAYERED|TRANSPARENT|TOPMOST|TOOLWINDOW|NOACTIVATE|NOREDIRECTIONBITMAP.
- D3D11CreateDevice, DCompositionCreateDevice, IDXGIFactory2::CreateSwapChainForComposition (premultiplied).
- ID2D1Factory1/ID2D1DeviceContext, ID2D1PathGeometry, IDWriteFactory/TextLayout.
- DwmFlush for the 60 Hz tick. EnumDisplayMonitors, GetDpiForMonitor.
- SetWindowDisplayAffinity (WDA_EXCLUDEFROMCAPTURE / WDA_NONE). SetWindowLongPtrW to toggle TRANSPARENT over the pill.
- SetWinEventHook (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_DESTROY, EVENT_SYSTEM_FOREGROUND).
- GetCurrentInputMessageSource (reject IMO_INJECTED), GetMessageExtraInfo vs EVENT_TAG.
- UiaRaiseNotificationEvent (throttled to 1.5 s).

-------------------------------------------------
**P6 VOICE: microphone, push-to-talk, TTS, playback, Live, STT fallback, speech models**

Owned: app/voice/{mod.rs, pcm.rs, kept_audio.rs, talk.rs, live.rs, speaker.rs, speech_models.rs, mic.rs, devices.rs, mic_permission.rs, playback.rs, tts.rs, openai_tts.rs, stt_fallback.rs}

Public API:
```rust
pub struct Chunker; impl Chunker { pub fn new(rate:u32, ms:u32)->Self; pub fn push(&mut self, s:&[i16]) -> Vec<Vec<u8>> /*LE*/; pub fn flush(&mut self)->Option<Vec<u8>> }
pub fn level(samples:&[i16]) -> f32;  pub struct StallWatch; impl StallWatch { pub fn on_chunk(&mut self, now_ms:u64); pub fn stalled(&self, now_ms:u64)->bool }
pub fn downmix_resample(src:&[f32], ch:u16, rate:u32) -> Vec<i16>;   // fallback when AUTOCONVERTPCM unavailable
pub struct KeptAudio; impl KeptAudio { pub fn push(&mut self, b:&[u8]); pub fn take(&mut self)->Vec<u8> }   // cap 24000*2*120
pub enum TalkInput { ChordDown, ChordUp, Esc } 
pub struct TalkController; impl TalkController { pub fn on(&mut self, i:TalkInput, busy:bool, now_ms:u64) -> Vec<TalkAction> }  // StartMic | StopMic | Send(HostCommand) | StopSpeech
pub struct LiveController; impl LiveController { pub fn on_state(&mut self, s:&LiveState)->Vec<LiveAction>; pub fn on_activity(&mut self, a:&LiveActivity)->Vec<LiveAction> }
pub struct Speaker; impl Speaker { pub fn say(&mut self, text:&str)->u64 /*generation*/; pub fn stop(&mut self); pub fn current(&self)->u64 }
pub fn speech_model_args(op:&str, model:&str) -> Vec<String>; pub fn parse_progress(line:&str) -> Option<Progress>;
pub struct Mic; impl Mic { pub fn start(device:Option<&str>, on_chunk:Box<dyn FnMut(Vec<u8>, f32)+Send>) -> Result<Mic,String>; pub fn stop(self) }
pub fn input_devices() -> Vec<(String /*id*/, String /*name*/)>;  pub fn mic_access() -> MicAccess;
pub struct Player; impl Player { pub fn new()->Result<Self,String>; pub fn push_pcm(&mut self, gen:u64, pcm:&[u8]); pub fn flush(&mut self) }
pub struct SystemTts; impl SystemTts { pub fn voices()->Vec<(String,String)>; pub fn speak(&mut self, text:&str, voice:Option<&str>, rate:f32, gen:u64) }
pub fn transcribe_on_device(pcm24k:&[u8], locale:&str) -> Result<String,String>;   // SAPI in-proc, resample to 16 kHz
```
- PTT chord edges come from the extended Monitor (P0 edit to win/monitor.rs): `Monitor::start_with_keys(Box<dyn Fn(KeyEdge)+Send>)`.

Existing APIs called: core::media (through P1 HostCommand::AudioChunk), freefall_windows::win::monitor (KeyEdge), P1 brain_cli, P2 vault (OPENAI_API_KEY for openai_tts), P3 hotkeys and shortcuts.

Tests:
- Chunker (1920-byte chunks, tail flush). Level dB mapping. StallWatch.
- KeptAudio cap.
- TalkController: press → StartMic; release → AudioEnd; press while busy → Stop; Esc → StopSpeech; 120 s cap.
- LiveController flush on interrupted or user activity.
- Speaker generations. Progress parser fixtures. Resampler.

Windows APIs:
- IMMDeviceEnumerator (EnumAudioEndpoints eCapture, GetDevice, GetDefaultAudioEndpoint eCommunications), IMMNotificationClient, PKEY_Device_FriendlyName.
- IAudioClient::Initialize (AUDCLNT_STREAMFLAGS_EVENTCALLBACK|AUTOCONVERTPCM|SRC_DEFAULT_QUALITY, WAVEFORMATEX 24000/1/16), IAudioCaptureClient, IAudioRenderClient, IAudioClient::Reset.
- AvSetMmThreadCharacteristicsW("Audio").
- The registry CapabilityAccessManager\ConsentStore\microphone.
- Windows.Media.SpeechSynthesis.SpeechSynthesizer, Windows.Media.Playback.MediaPlayer, MediaSource.CreateFromStream. SAPI ISpVoice (SPF_ASYNC|SPF_PURGEBEFORESPEAK) as the alternative.
- SAPI ISpRecognizer (CLSID_SpInprocRecognizer), ISpStream::SetBaseStream over SHCreateMemStream, ISpRecoGrammar::LoadDictation, SpEnumTokens.
- WinHTTP for OpenAI TTS (shared Http trait from P2).

-------------------------------------------------
**P7 SYSTEM: open launcher, clipboard image, password mask, frame gate, updates, elevation, self-test**

Owned:
- clients/windows/src/launch_match.rs (new, pure)
- clients/windows/src/win/launch.rs (new)
- clients/windows/src/win/clipboard_image.rs (new)
- clients/windows/src/secure_mask.rs (new, pure)
- clients/windows/src/win/secure_scan.rs (new)
- clients/windows/src/frame_gate.rs (new, pure)
- app/system/{mod.rs, seams.rs, updates.rs, win_trust.rs, elevation.rs, self_test.rs, shot.rs}

Public API:
```rust
// launch_match.rs
pub struct Candidate { pub name:String, pub kind:OpenKind /*App|Folder|Url*/, pub id:String }
pub fn best_match(query:&str, c:&[Candidate]) -> Option<&Candidate>;
// win/launch.rs
pub struct WinOpener; impl core::backend::Opener for WinOpener { fn open(&mut self, name:&str, background:bool) -> Result<OpenResult,String> }
// win/clipboard_image.rs
pub struct WinClipboard; impl core::backend::Clipboard for WinClipboard { fn put_png(&mut self, png:&[u8]) -> Result<(),String> }
// secure_mask.rs
pub enum FocusProbe { Password([f64;4]), NotPassword, Unknown }
pub enum MaskDecision { Send{black:Vec<[f64;4]>}, Hold(String) }
pub fn decide(focus:FocusProbe, scanned:&[[f64;4]], scan_fresh:bool, region:[f64;4]) -> MaskDecision;
pub fn blackout(img:&mut crate::frame::Bgra, rects_px:&[[u32;4]]);
// win/secure_scan.rs
pub struct SecureScan; impl SecureScan { pub fn new()->Result<Self,String>; pub fn focus(&self, timeout:Duration)->FocusProbe; pub fn scan(&mut self, hwnds:&[isize], budget_nodes:usize, deadline:Duration)->Vec<[f64;4]> }
// frame_gate.rs
pub struct FrameGate; impl FrameGate { pub fn new(threshold:u8, heartbeat_ms:u64)->Self; pub fn check(&mut self, img:&crate::frame::Bgra, now_ms:u64) -> Option<Option<[u32;4]>> /*None=skip, Some(rect)*/ }
// app/system
pub fn parse_update(json:&str) -> Result<UpdateInfo,String>; pub fn may_install(busy:bool, confirm_open:bool, held_keys:bool, pending_text:bool) -> bool;
pub fn verify_msi(path:&Path, publisher:&str) -> Result<(),String>; pub fn schedule_install(msi:&Path, relaunch:&Path) -> Result<(),String>;
pub fn foreground_elevated() -> bool;
pub fn run_self_test(dir:&Path) -> i32; pub fn shot(name:&str, out:&Path) -> Result<(),String>;
```
Existing APIs called: core::backend Opener and Clipboard (new traits, P0). freefall_windows::{frame::Bgra, uia, win::probe}. P1 brain_cli (update). P1 Host with a fake factory (self-test).

Tests:
- best_match: exact, prefix and ambiguity rules.
- decide() decision tree: focused password → black; unknown → hold; stale scan; rects outside the region.
- blackout pixels. FrameGate (no change → skip; change → rect; heartbeat).
- parse_update fixtures from src/freefall/update.py tests. may_install table.
- Self-test with fakes runs on any OS (fake capture, scripted brain).

Windows APIs:
- SHGetKnownFolderItem(FOLDERID_AppsFolder), IShellItem/IEnumShellItems, IApplicationActivationManager::ActivateApplication, ShellExecuteExW, SHGetKnownFolderPath, AllowSetForegroundWindow.
- WIC IWICImagingFactory decode to 32bpp, then CF_DIBV5. RegisterClipboardFormatW("PNG").
- UIA GetFocusedElement, UIA_IsPasswordPropertyId, CacheRequest BoundingRectangle, IUIAutomation2 ConnectionTimeout/TransactionTimeout.
- WinVerifyTrust(WINTRUST_ACTION_GENERIC_VERIFY_V2), CryptQueryObject, CertGetNameStringW. msiexec through CreateProcessW after exit.
- OpenProcessToken/GetTokenInformation(TokenElevation).
- PrintWindow(PW_RENDERFULLCONTENT).
- WerSetFlags.

== 3. SHARED-FILE CHANGES (all owned by P0 INTEGRATOR) ==

**Phase A** (must land first; every item is test-covered with fakes):

1. **clients/Cargo.toml**
   - `members` adds "windows-app".
   - `[workspace.dependencies]` adds `freefall-windows = { path = "windows" }`.
   - No new external crates. Reuse serde =1.0.230, serde_json =1.0.157, regex =1.13.2 and getrandom =0.4.4 as already pinned.
   - Regenerate Cargo.lock. Only local package entries change; adding `windows` features does not change the lock.

2. **clients/windows-app/Cargo.toml**
   - Package name freefall-app; `[lib]` src/lib.rs; `[[bin]]` freefall-app src/main.rs.
   - deps: freefall-client-core, freefall-windows, freefall-lines, serde, serde_json, regex, getrandom (all `.workspace = true`).
   - `[target.'cfg(windows)'.dependencies.windows] version="=0.62.2"` with the features in section 4.

3. **clients/protocol/src/lib.rs**
   - New BrainEvent variants: SafetyStarted, SafetyFinished (brain.rs SafetyEvent), InkDraw, ClockReport, LiveState, LiveTranscript, LiveActivity, plus `VoiceOut(Vec<u8>)` (built by the session, never parsed).
   - TaskUpdated: task_id as an int-or-string String; notes (string or list); origin; routine.
   - WireCommand: ax_only, image{png,width,height}. Commands: turn. SessionCreated: routines.
   - SessionCreate: capture, confirmations, app_notes.
   - ClientState: ax_focus, frames_held, frames_held_since.
   - Typed InputTextAppend{text, replay, spoken, routine_only, pointer}, AudioEnd{pointer}, LiveStart, MemorySet, AnswerInsert, TaskRef, DrawEvent.
   - Keep CAPABILITIES as the base list.
   - clients/protocol/src/brain.rs: allow `pointer` (see item 11).

4. **clients/core/src/safety.rs**
   - Add the unit variant `ConfirmPolicy::Ask`. Keep Copy, Eq and Default (Deny).

5. **clients/core/src/session.rs**
   - ClientConfig: add `extra_capabilities: Vec<String>`, `confirmations: Option<bool>`, `app_notes: Option<bool>`. Defaults in `new()`.
   - Sending: start() sends `capture` and the dynamic capabilities.
   - Confirm path: under Ask, handle() stores `PendingConfirm{confirm_id, cmd_id, summary, deadline}`. Add `pub fn pending_confirm(&self)->Option<&PendingConfirm>` and `pub fn reply_confirm(&mut self, id:&str, approved:bool)->Result<(),String>`. Auto-deny on deadline (checked in pump), on stop, and on a Paused/Listening label. Never approve after stopped.
   - VoiceOut: pump decodes binary frames with media::decode. Kind 3 returns `Some(BrainEvent::VoiceOut(pcm))`; kinds 1 and 2 from the brain are rejected.
   - Senders: `send_input(text, InputFlags)` (replay/spoken exclusivity), `send_audio(&[u8])` (own wrapping seq, kind 2), `audio_end(Option<Point>)`, `live_start(Option<&str>, bool)`, `live_stop()`, `set_memory(&str)` (truncate to 2000 chars), `insert_answer(&str)`, `task_action(TaskActionKind, &str)`, `draw_event(&DrawEvent)`, `send_client_state(ClientState)`.
   - Stop and resume: `pub fn user_stop(&mut self)->Result<(),String>` takes the KillAll path (release, drain, nack escape). `pub fn resume(&mut self)` clears stopped and resets the arbiter KillSwitch. Add a takeover_pending guard (set on an Interrupt nack, cleared on Paused/Listening) and a bounded seen-cmd_id dedup (256).
   - `pub fn to_global(&self, frame_seq:u32, x:f64, y:f64)->Option<(f64,f64)>` using the stored Mapping.
   - Seams, without changing Backends: `set_overlay(Box<dyn Overlay>)`, `set_opener(Box<dyn Opener>)`, `set_clipboard(Box<dyn Clipboard>)`.
   - Line routing: draw lines go to the Overlay and ack via "overlay"; without an overlay, legacy ink, point and draw lines ack "noop". copy goes to the Clipboard (dry-run plans; without one, refuse as today). open goes to the Opener (without one, refuse as today). ax_only is passed to Accessibility::act.
   - Capture: honour `Frame.changed_rect`. Capture errors starting with `backend::HELD_PREFIX` mark frames_held instead of failing.
   - Accept "Ask" in the ax_focus etc. wiring.

6. **clients/core/src/backend.rs**
   - Add `pub trait Overlay { fn line(&mut self, verb:&str, line:&str, mapping:&Mapping, element:Option<[f64;4]>, mode:Mode) -> Result<&'static str,String>; fn clear(&mut self); }`.
   - Add `pub trait Opener { fn open(&mut self, name:&str, background:bool)->Result<OpenResult,String>; }` and `pub trait Clipboard { fn put_png(&mut self, png:&[u8])->Result<(),String>; }`.
   - Frame gains `pub changed_rect: Option<[f64;4]>`. Update every constructor in core/fakes.rs, windows/win/capture.rs and linux/*.
   - Add `pub const HELD_PREFIX: &str = "frame held: "`.
   - AxAction gains an ax_only flag, or a separate `act_ax_only` method with a default.

7. **clients/core/src/lines.rs**
   - Add `Line::Ink{shape, …}` for circle/arrow/highlight/clear, `Line::Draw{verb}` (via `freefall_lines::draw::is_any_draw_verb`), `Line::Copy{rect}`, `Line::Point{x,y,label}`. All have posts_input()=false except copy, which is non-input but mutating.
   - Add freefall-lines to core/Cargo.toml.
   - **core/src/plan.rs**: phase C only (SKY-11 eased moves).
   - **core/src/runner.rs**: no behaviour change. The CLI drive refusal stays, and its new-variant arms are unaffected.

8. **clients/windows/src/brain.rs**
   - Add `pub struct BrainOptions{app_provider, stt, stt_language, only_named_hosted:bool, env:Vec<(String,String)>, strip_env_suffix:Option<&'static str>, pipe_output:bool}` and `pub fn command_with(python, addr, token, &BrainOptions)->Command` (keeping FREEFALL_EXIT_WITH_APP and the token).
   - Add `pub fn ensure_quiet(...)->Result<(Ensured, Vec<String>),String>`, which returns notes instead of printing them.
   - Leave `command` and `ensure` unchanged for the CLI.

9. **clients/windows** existing-file edits:
   - **src/lib.rs**: add `pub mod own_windows; pub mod injected; pub mod secure_mask; pub mod frame_gate; pub mod launch_match;`. win/mod.rs adds `pub mod launch; pub mod clipboard_image; pub mod secure_scan;`.
   - **src/win/monitor.rs**: add `pub enum KeyEdge{Down{vk,mods,injected},Up{vk,…}}` and `Monitor::start_with_keys(observer)`. Callbacks stay channel-only, with no work inside the hook.
   - **src/hooks.rs**: `counts_as_user_input` exempts the configured talk chord (`pub fn set_talk_chord(Option<(u32,u8)>)`).
   - **src/keys.rs**: call `own_windows::blocks_click` in require_on_target, call `injected::mark_acting` when posting, and extend the NAMED table (F13-F24, numpad, media keys, apps) plus AltGr through KEYEVENTF_UNICODE (W-KEYS).
   - **src/background.rs**: call `injected::mark_acting`.
   - **src/winlist.rs**: add `pub fn shareable_windows(raws, image_path, own_pid) -> Vec<(u32 pid, String exe, String title, Option<String> refusal)>` and exclude own_pid from paint_order inputs.
   - **src/win/capture.rs** and **src/frame.rs**: per-frame hook `WinCapture::set_filter(Box<dyn FnMut(&mut Bgra, [f64;4]) -> Result<(),String>>)` for secure_mask, plus FrameGate → changed_rect. Re-resolve the Private-mode monitor each cycle (W-CAPTURE-SCOPE). Note GraphicsCaptureSession.IsBorderRequired.
   - **src/uia.rs**: ax_only path (ax_focus_failed); help/ancestor/layer fields; full-screen ax.query from the foreground window.
   - **windows/Cargo.toml**: add the features needed by the new clients/windows files: Win32_UI_Shell, Win32_UI_Shell_Common, Win32_System_DataExchange, Win32_Security (TokenElevation in tests not needed).

10. **clients/core/tests/spec.rs**: every brain example decodes to a variant other than Other.

11. **protocol/freefall-protocol.v1.json** and **protocol/README.md**, all additive and v1-compatible:
    - Optional `pointer{x,y}` on input.audio.end (new `AudioEnd` def) and InputTextAppend. This is needed only if those defs set additionalProperties:false (unverified).
    - Replace x-draw.x-todo.windows with "implemented in freefall-app; the headless CLI still acks as no input".
    - Run `make test-protocol` and tests/test_protocol_spec.py.

12. **Python brain**
    - Phase B: scripts/dmg_brain.py adds `local-stt` to TARGETS['windows'] extras; regenerate scripts/brain-lock-windows.txt (W-BRAIN-STT).
    - Phase B: confirm `serve --stt` exists (UNVERIFIED). If not, add it beside `--stt-language` in src/freefall/cli.py.
    - Phase C: session.create.speed and session.created echo (server/session.py, brain/loop.py settle, config.py, model_picks). `style` capability plus line (draw.py/commands.py, brain/prompt.py, safety/gate.py no-input class). session.create.overlay_style. Optionally live/agent.py uses the session platform.

13. **Packaging and CI** (phase B)
    - clients/windows/packaging/Freefall.wxs: add bin\freefall-app.exe. The Start shortcut targets it, with an icon and System.AppUserModel.ID "Freefall.App". A second shortcut "Freefall (terminal)" points at freefall.cmd. Add util:CloseApplication / RestartManager, WIXUI_EXITDIALOGOPTIONALCHECKBOX, and MajorUpgrade. Consider per-user scope.
    - Update build-msi.ps1 (build `-p freefall-app --release --locked`, signtool when a certificate is present), check-msi.ps1 and scripts/ci/check_msi.py.
    - .github/workflows/ci.yml: add `freefall-app --self-test` on windows-latest. .github/workflows/release.yml: ship the signed app.
    - docs/what-leaves-your-computer: add the Windows app section (SKY-18).

**Phase B wiring** (P0 owns app/main.rs and app/context.rs):
- UI-thread message loop.
- WinUiSink → AppModel → effects (P5 overlay, P6 speaker, P2 TaskBook).
- Host spawned with WinFactory (P5 DrawGate set as the overlay; P7 WinOpener and WinClipboard set as seams; secure_mask filter installed).
- Settings changes → BrainManager restart or reconnect.
- Hotkeys and KeyEdge → TalkController.

== 4. `windows` CRATE FEATURES (version =0.62.2; all names checked in the registry copy) ==

**clients/windows-app** (cfg(windows)): every feature already used by clients/windows (Foundation, Graphics, Graphics_Capture, Graphics_DirectX, Graphics_DirectX_Direct3D11, Win32_Foundation, Win32_Graphics_Direct3D, Win32_Graphics_Direct3D11, Win32_Graphics_Dwm, Win32_Graphics_Dxgi, Win32_Graphics_Dxgi_Common, Win32_Graphics_Gdi, Win32_Graphics_Imaging, Win32_System_Com, Win32_System_Com_StructuredStorage, Win32_System_LibraryLoader, Win32_System_Memory, Win32_System_Ole, Win32_System_Threading, Win32_System_Variant, Win32_System_WinRT, Win32_UI_Accessibility, Win32_UI_HiDpi, Win32_UI_Input_KeyboardAndMouse, Win32_UI_WindowsAndMessaging), plus:
- Shell and UI: Win32_UI_Shell, Win32_UI_Shell_Common, Win32_UI_Shell_PropertiesSystem, Win32_UI_Controls, Win32_UI_Controls_Dialogs, Win32_UI_Input_Ime
- Overlay: Win32_Graphics_Direct2D, Win32_Graphics_Direct2D_Common, Win32_Graphics_DirectWrite, Win32_Graphics_DirectComposition
- Audio and speech: Win32_Media_Audio, Win32_Media_Audio_Endpoints, Win32_Media_KernelStreaming, Win32_Media_Multimedia, Win32_Media_Speech, Win32_Devices_FunctionDiscovery, Win32_Devices_Properties
- Security, vault, trust: Win32_Security, Win32_Security_Credentials, Win32_Security_Authorization, Win32_Security_Cryptography, Win32_Security_WinTrust
- System: Win32_System_Registry, Win32_System_JobObjects, Win32_System_DataExchange, Win32_System_Environment, Win32_System_SystemInformation, Win32_System_ErrorReporting, Win32_System_Diagnostics_Debug, Win32_Storage_FileSystem, Win32_Globalization, Win32_Networking_WinHttp
- WinRT: Media_SpeechSynthesis, Media_Playback, Media_Core, Storage_Streams, UI_Notifications, Data_Xml_Dom
- Optional: Security_Authorization_AppCapabilityAccess (exists) for the microphone check; Media_SpeechRecognition (exists, unused by default)

**clients/windows additions:** Win32_UI_Shell, Win32_UI_Shell_Common, Win32_System_DataExchange, Win32_Security (for launch.rs, clipboard_image.rs and secure_scan.rs; WIC Imaging and UIA are already enabled).

== 5. RISKS ==

1. **Thread affinity.** Client and backends are not Send; win::init needs MTA, while the UI thread needs STA for TaskDialog, WinRT toasts and clipboard. The worker must own all of win::*, and the UI thread calls OleInitialize. Never call win::init on the UI thread. The manifest sets DPI first, and win::init tolerates that.
2. **Drive safety.** The SendInput, takeover and held-key paths have never run on a real desktop. Ship Drive behind the TODO(drive) checklist as a release gate. Tests stay on fakes only.
   - UIPI blocks hooks and input to elevated windows: detect, warn and pause.
   - uiAccess=true would need signing plus Program Files; defer it.
3. **Privacy regression.** Today full-screen frames reach the brain unmasked even with a password field visible. F27 must land before the app ships full-screen Live or Drive.
   - Own windows must carry WDA_EXCLUDEFROMCAPTURE from creation, because WGC would otherwise capture the command box and the pill.
   - Before Windows 10 2004, WDA_EXCLUDEFROMCAPTURE falls back to WDA_MONITOR, which shows black. Detect that and warn.
4. **Hook timeouts.** LowLevelHooksTimeout silently unhooks slow callbacks. KeyEdge observers must be channel sends only, and hooks_lost() must stay wired.
5. **Hotkey collisions.** Ctrl+Space conflicts with CJK IMEs and Win+Space with the input switcher. RegisterHotKey has no key-up, so push-to-talk depends on the low-level hook.
6. **No WebView2 (rejected).** It would add wry, tao and webview2-com, none of which is in Cargo.lock, and that breaks the exact-pin policy. Native Win32 pages are more code (P4 and P3 are the largest UI packages) and need careful DPI and dark-mode work (ComCtl32 v6 has limited dark-mode support; use DWMWA_USE_IMMERSIVE_DARK_MODE plus owner draw where needed).
7. **Manifest embedding** through `/MANIFESTINPUT` works only with the MSVC linker. The gnu target is unsupported, and CI uses msvc. Icons through include_bytes! avoid the need for a .rc file.
8. **Cross-OS CI.** clippy runs with `-D warnings --all-targets` on Linux, so every Win32 file needs `#[cfg(windows)]` and pure modules need no dead-code warnings. Adding a field to Frame touches linux/* constructors.
9. **Protocol drift.** Brain-side `pointer` versus the schema (amend before sending). `serve --stt` is unverified. Draw parity must use freefall-lines, which is kept line for line with src/freefall/draw.py.
10. **Brain lifecycle.** Job Objects plus FREEFALL_EXIT_WITH_APP prevent orphan brains. Port fallback can pick up a foreign listener, so the owner proof stays mandatory. Keys go only into the child environment and must never be logged (redact the brain.log pump too).
11. **Updates.** The MSI is per-machine and needs UAC, and it is unsigned today, so WinVerifyTrust fails until there is a signing certificate. Smart App Control may block the unsigned .pyd/.dll files of local-stt.
12. **Exclusive-fullscreen D3D apps** cannot be overlaid. Document this.
13. **Confirm semantics.** Skydive goes ahead after a pause; Freefall denies on timeout (v1 contract). Keep deny.
14. **Scope size.** P0 phase A (core and protocol) is on the critical path, size L. Until it lands, P1-P7 build against contracts.rs and fakes, so mismatches surface only at phase B. Keep contracts.rs frozen after review and add to it only through P0.
