//! `freefall-app.exe --self-test DIR` (F36, UI-26): an isolated run that
//! touches nothing of the user's. Its profile is `DIR/profile` (no vault, no
//! settings of the user's), capture is the fake one, the brain is scripted
//! in memory, and nothing reaches the real desktop: no input, no screen, no
//! microphone, no clipboard, no window. It writes `DIR/result.json`:
//!
//! ```json
//! {"ok": true, "version": "0.3.0", "profile": "DIR/profile",
//!  "checks": [{"name": "session", "ok": true, "detail": "...", "ms": 12}]}
//! ```
//!
//! The exit code is 0 when every check passed, 1 when one failed, 2 when
//! the result could not be written. CI runs it on the Windows runner.
//! P0 may add checks (the real brain with the demo provider on a free
//! port) through [`run_self_test_with`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use freefall_client_core::fakes::{self, FakeClipboard, FakeOpener};
use freefall_client_core::media;
use freefall_client_core::protocol::{Mode, ev};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::frame::Bgra;
use freefall_windows::launch_match::{self, OpenPlan};
use freefall_windows::secure_mask::{self, FocusProbe};
use serde::Serialize;
use serde_json::{Value, json};

use crate::contracts::AppSettings;
use crate::system::updates;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub ms: u64,
}

/// A check's work, given the isolated profile folder: Ok(detail) or Err(why).
pub type CheckFn = Box<dyn FnOnce(&Path) -> Result<String, String>>;

/// One more check: its name and its work.
pub type ExtraCheck = (String, CheckFn);

/// The built-in checks only.
pub fn run_self_test(dir: &Path) -> i32 {
    run_self_test_with(dir, Vec::new())
}

pub fn run_self_test_with(dir: &Path, extra: Vec<ExtraCheck>) -> i32 {
    let profile = dir.join("profile");
    let mut checks = Vec::new();
    let mut run = |name: &str, f: CheckFn| {
        let t = Instant::now();
        // A panicking check fails; the others still run.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&profile)))
            .unwrap_or_else(|_| Err("the check panicked".into()));
        let (ok, detail) = match r {
            Ok(d) => (true, d),
            Err(e) => (false, e),
        };
        checks.push(Check {
            name: name.into(),
            ok,
            detail,
            ms: t.elapsed().as_millis() as u64,
        });
    };
    run("profile", Box::new(check_profile));
    run("session", Box::new(|_| check_session()));
    run("password-mask", Box::new(|_| check_mask()));
    run("frame-gate", Box::new(|_| check_gate()));
    run("open-rules", Box::new(|_| check_open_rules()));
    run("update-answer", Box::new(|_| check_update_parse()));
    for (name, f) in extra {
        run(&name, f);
    }
    let ok = checks.iter().all(|c| c.ok);
    let result = json!({
        "ok": ok,
        "version": env!("CARGO_PKG_VERSION"),
        "profile": profile.display().to_string(),
        "checks": checks,
    });
    match write_result(dir, &result) {
        Ok(()) if ok => 0,
        Ok(()) => 1,
        Err(_) => 2,
    }
}

fn write_result(dir: &Path, v: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("result.json.tmp");
    let body = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("result.json")).map_err(|e| e.to_string())
}

/// The result a run left, for CI and tests.
pub fn read_result(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(dir.join("result.json")).ok()?).ok()
}

/// The isolated profile: settings with the Mac defaults round-trip there.
fn check_profile(profile: &Path) -> Result<String, String> {
    std::fs::create_dir_all(profile).map_err(|e| format!("profile folder: {e}"))?;
    let s = AppSettings::default();
    let path: PathBuf = profile.join("settings.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let back: AppSettings =
        serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if back != s {
        return Err("settings did not round-trip".into());
    }
    Ok(format!("settings at {}", path.display()))
}

const T: Duration = Duration::from_millis(500);
/// A 1x1 PNG, base64.
const PNG_1X1: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) -> Result<(), String> {
        let env = json!({"type": kind, "id": "evt_self", "session": "s_self", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string())
    }
    fn next(&mut self) -> Result<(String, Value), String> {
        match self.0.recv(T)? {
            Some(Incoming::Text(t)) => {
                let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
                Ok((v["type"].as_str().unwrap_or("").to_string(), v["data"].clone()))
            }
            Some(Incoming::Binary(b)) => {
                let (kind, _, seq, payload) = media::decode(&b)?;
                Ok((
                    "media".into(),
                    json!({"kind": kind as u8, "seq": seq, "len": payload.len()}),
                ))
            }
            Some(Incoming::Closed) => Err("the client closed".into()),
            None => Err("the client sent nothing".into()),
        }
    }
    fn expect(&mut self, kind: &str) -> Result<Value, String> {
        let (k, d) = self.next()?;
        if k == kind {
            Ok(d)
        } else {
            Err(format!("expected {kind}, got {k}: {d}"))
        }
    }
}

/// A whole session against a scripted brain with fake backends: the
/// session.create, a frame, and open, copy and a draw line through the
/// app's seams (fakes here: nothing is launched or copied).
fn check_session() -> Result<String, String> {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say(
        "session.created",
        json!({"session": "s_self", "brain": "freefall/self-test"}),
    )?;
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(2))?;
    let create = brain.expect(ev::SESSION_CREATE)?;
    if create["mode"] != "drive" {
        return Err(format!("session.create said mode {}", create["mode"]));
    }
    let opener = FakeOpener::default();
    let clip = FakeClipboard::default();
    c.set_opener(Box::new(opener.clone()));
    c.set_clipboard(Box::new(clip.clone()));

    if !c.capture_once()? {
        return Err("the fake capture sent no frame".into());
    }
    brain.expect("media")?;
    let meta = brain.expect(ev::FRAME_META)?;
    let seq = meta["seq"].as_u64().ok_or("frame meta without seq")?;

    brain.say(
        ev::COMMANDS,
        json!({"cmds": [
            {"cmd_id": "s1", "line": "open \"Notepad\""},
            {"cmd_id": "s2", "line": "copy 1 2 30 40", "image": {"png": PNG_1X1}},
            {"cmd_id": "s3", "line": "circle 10 10 5", "frame_seq": seq},
        ]}),
    )?;
    c.pump(T)?;
    let results = brain.expect(ev::COMMAND_RESULTS)?;
    let r = results["results"].as_array().ok_or("no results")?;
    let by = |id: &str| r.iter().find(|x| x["cmd_id"] == id).cloned().unwrap_or(Value::Null);
    let (open, copy, draw) = (by("s1"), by("s2"), by("s3"));
    if open["ok"] != true || open["observed"]["open"] != "app" {
        return Err(format!("open: {open}"));
    }
    if copy["ok"] != true || clip.pngs.borrow().len() != 1 {
        return Err(format!("copy: {copy}"));
    }
    if draw["ok"] != true || draw["observed"]["via"] != "noop" {
        return Err(format!("draw without an overlay: {draw}"));
    }
    if !handles.posted.borrow().is_empty() {
        return Err("open, copy or draw sent input".into());
    }
    if opener.opened.borrow().first().map(|(n, _)| n.as_str()) != Some("Notepad") {
        return Err("the launcher seam was not used".into());
    }
    Ok(format!("session.create, frame {seq}, open, copy and draw acknowledged"))
}

fn check_mask() -> Result<String, String> {
    let region = [0.0, 0.0, 40.0, 20.0];
    let mut img = Bgra {
        width: 40,
        height: 20,
        data: vec![255; 40 * 20 * 4],
    };
    if secure_mask::apply(&mut img, region, FocusProbe::Unknown, &[], true).is_ok() {
        return Err("an unknown focus was not held".into());
    }
    secure_mask::apply(&mut img, region, FocusProbe::Password([4.0, 4.0, 8.0, 4.0]), &[], true)?;
    let px = |x: usize, y: usize| &img.data[(y * 40 + x) * 4..(y * 40 + x) * 4 + 4];
    if px(5, 5) != [0, 0, 0, 255] || px(0, 0) != [255, 255, 255, 255] {
        return Err("the password field was not blacked out exactly".into());
    }
    Ok("focused field black, unknown focus held".into())
}

fn check_gate() -> Result<String, String> {
    let mut g = crate::system::seams::frame_gate();
    let img = Bgra::black(64, 40);
    if g.check(&img, 0) != Some(None) || g.check(&img, 10).is_some() {
        return Err("the gate did not skip an unchanged frame".into());
    }
    let mut changed = img.clone();
    for p in changed.data.chunks_exact_mut(4).take(64 * 8) {
        p.copy_from_slice(&[255, 255, 255, 255]);
    }
    match g.check(&changed, 20) {
        Some(Some(r)) if r[1] == 0 && r[3] >= 8 => Ok(format!("changed rect {r:?}")),
        other => Err(format!("the gate missed a change: {other:?}")),
    }
}

fn check_open_rules() -> Result<String, String> {
    let home = "C:\\Users\\self-test";
    let cases = [
        ("https://example.com", true),
        ("file:///C:/Windows/System32", false),
        ("Downloads", true),
        ("Notepad", true),
    ];
    for (name, ok) in cases {
        if launch_match::plan_open(name, home).is_ok() != ok {
            return Err(format!("open \"{name}\" planned wrongly"));
        }
    }
    match launch_match::plan_open("file:///x", home) {
        Err(launch_match::OPEN_SCHEME_REFUSED) => {}
        other => return Err(format!("file: links: {other:?}")),
    }
    if !matches!(launch_match::plan_open("~", home), Ok(OpenPlan::Path(p)) if p == home) {
        return Err("~ is not the profile folder".into());
    }
    Ok("links, folders and app names".into())
}

fn check_update_parse() -> Result<String, String> {
    let up = r#"{"current":"0.3.0","message":"Freefall is up to date.","status":"up_to_date"}"#;
    match updates::parse_update_for(up, "0.3.0")? {
        updates::UpdateInfo::UpToDate(_) => {}
        other => return Err(format!("{other:?}")),
    }
    if updates::may_install(true, false, false, false) {
        return Err("would install while busy".into());
    }
    Ok("up_to_date read; never installs while busy".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("freefall-selftest-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_self_test_passes_with_fakes_and_writes_its_result() {
        let dir = scratch("pass");
        let code = run_self_test(&dir);
        let r = read_result(&dir).expect("result.json");
        assert_eq!(code, 0, "{r:#}");
        assert_eq!(r["ok"], true);
        let names: Vec<&str> = r["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "profile",
                "session",
                "password-mask",
                "frame-gate",
                "open-rules",
                "update-answer"
            ]
        );
        assert!(dir.join("profile").join("settings.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_or_panicking_extra_check_fails_the_run() {
        let dir = scratch("fail");
        let extra: Vec<ExtraCheck> = vec![
            ("brain".into(), Box::new(|_: &Path| Err("no brain".to_string()))),
            ("boom".into(), Box::new(|_: &Path| panic!("boom"))),
            ("fine".into(), Box::new(|p: &Path| Ok(format!("{}", p.display())))),
        ];
        assert_eq!(run_self_test_with(&dir, extra), 1);
        let r = read_result(&dir).unwrap();
        assert_eq!(r["ok"], false);
        let checks = r["checks"].as_array().unwrap();
        let get = |n: &str| checks.iter().find(|c| c["name"] == n).unwrap().clone();
        assert_eq!(get("brain")["detail"], "no brain");
        assert_eq!(get("boom")["detail"], "the check panicked");
        assert_eq!(get("fine")["ok"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
