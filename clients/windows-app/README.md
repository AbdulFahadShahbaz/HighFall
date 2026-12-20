# Freefall for Windows (tray app)

`freefall-app.exe`: the macOS app's features on Windows, built on the shared
client core (`clients/core`) and the Windows backends (`clients/windows`).
It lives in the notification area, starts the bundled brain, and runs the
same sessions as the Mac app. The plan and the feature list (F01-F37):
`WINDOWS_APP_PLAN.md` at the repository root.

## What it does

- **Tray icon and command box.** Click the icon (or the open shortcut) for
  the command box: type a task, pick the mode (Dry run, Guide, Background,
  Drive), use the mic button, see the last three tasks and the answer. The
  tray menu has Settings, Check for updates and Quit. The tooltip says who
  receives data. Only one copy runs; starting it again opens the box.
- **First run.** Onboarding (model, key, microphone, permissions, practice),
  then the disclosure before the first frame leaves the computer. Private
  mode asks which app Freefall may see.
- **Modes.** Dry run is the default. Drive acts on the whole computer, and
  only after the Drive dialog and with "Allow Drive mode" on in Settings.
  Background acts on one app only. Guide explains, points and draws, and never
  acts.
- **Stopping.** Press Esc twice, click Stop on the overlay, press the stop
  shortcut, or press the talk shortcut while a task runs. Each one stops the
  task and lets go of any held key or button.
- **The brain.** The app starts the bundled brain (`brain\python\python.exe
  -I -B -u -m freefall.cli serve ...`) in a job object, so the brain ends when
  the app does. Keys live in Credential Manager (`Freefall/<ACCOUNT>`) and
  reach the brain only through its environment. In a development checkout
  with no bundled python, it uses `FREEFALL_PYTHON`, then the checkout's
  `.venv`.
- **Overlay.** The companion follows the pointer, flies to targets, shows the
  confirmation pill with its countdown, and draws shapes, ink and the answer
  card. A drawing over a password field is refused. The look (text and
  background colours, size, pointer speed) is set in Settings, or by the
  model with a `style` line when the user asks for it (capability `style`).
  A `style` line whose colours would be hard to read is refused.
- **Voice.** Push to talk with the talk shortcut or the mic button
  (24 kHz WASAPI capture sent to the brain), spoken replies through the
  Windows voice or OpenAI (the Windows voice takes over if OpenAI fails),
  and local dictation when the brain's speech-to-text is unavailable.
- **Privacy.** The password mask blacks out password fields on every frame.
  If the mask cannot start, frames are held, never sent unmasked.
  "Let the model see Freefall" decides whether Freefall's own windows are
  captured. Memory and history stay in `%LOCALAPPDATA%\Freefall` (memory is
  readable by the user only).
- **Settings and History.** The Mac app's panes (General, Models, Speech,
  Shortcuts, Privacy, Memory, Notes, Advanced) and the task history. A
  history task can be replayed in Dry run.
- **Session speed.** The speed slider at its top end asks the brain for the
  `fastest` tier, which waits less for apps to respond.
- **Updates.** "Check for updates" asks the bundled brain's updater and says
  whether a new version is out.

## Build

From the repository root (Windows, the pinned Rust toolchain):

```
cargo build --manifest-path clients/Cargo.toml -p freefall-app --release --locked
```

The binary is `clients/target/release/freefall-app.exe`. The MSI
(`clients/windows/packaging/build-msi.ps1`) builds it together with
`freefall-windows.exe`. It adds a Start menu entry "Freefall" for the tray
app and "Freefall (terminal)" for `freefall.cmd`.

## Run

- Installed: Start menu > Freefall.
- From a checkout: `pip install -e ".[dev]"` into `.venv` (or set
  `FREEFALL_PYTHON` to a python with the brain installed), then run
  `clients/target/debug/freefall-app.exe`.
- `--background`: start in the tray without opening anything (the
  open-at-sign-in entry uses this).
- `--self-test DIR`: an isolated run with fakes that writes
  `DIR/result.json` (CI runs it). It shows no windows and sends no input.
- `--shot NAME` (`settings`, `history`, `onboarding`): a picture of one of
  Freefall's own windows, for the docs.

## Test

```
cargo clippy --manifest-path clients/Cargo.toml -p freefall-app --all-targets --locked -- -D warnings
cargo test --manifest-path clients/Cargo.toml -p freefall-app --locked
```

The tests never capture the screen, install hooks, send input, open the
microphone or play sound. Everything that does is behind `#[cfg(windows)]`,
and the logic is tested with fakes. The crate also builds off Windows,
where it has no UI and runs only the self-test.

## Layout

| Module | Owner | What |
| --- | --- | --- |
| `app.rs`, `win_app.rs` | P0 | Settings to session specs, actions; the UI thread and its wiring |
| `host/` | P1 | Session worker, brain manager, job objects, consent bridge |
| `store/` | P2 | Settings, vault, history, memory, models, report, open at sign-in |
| `shell/` | P3 | Tray, command box, app model, shortcuts, notices, theme |
| `pages/` | P4 | Settings, history, onboarding, disclosure, pickers, Drive dialog |
| `overlay/` | P5 | Companion, flight, confirmation pill, drawing |
| `voice/` | P6 | Microphone, push to talk, speech out, dictation fallback |
| `system/` | P7 | Launcher, clipboard, password mask, frame gate, updates, self-test |

## Limitations

- The onboarding "first look" (a demo run before any key is set) is not
  wired: the practice step does the same thing on the user's own screen,
  once the brain runs.
- "Check for updates" only reports a new version. Installing it from the app
  (download, signature check, msiexec) exists in `system::updates`, but is
  not offered from the tray yet.
- The overlay stores the `size` from a `style` line but does not scale its
  text with it yet. Colours and pointer speed take effect at once.
- The bundled brain has no on-device speech-to-text model on Windows:
  adding the `local-stt` extra needs `scripts/brain-lock-windows.txt`
  regenerated, which needs the network.
- The Linux build of this crate (no UI) is type-checked only through the
  OS-neutral modules. It is not built in CI here.
