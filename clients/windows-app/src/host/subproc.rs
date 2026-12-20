//! The brain's one-shot commands (`speech-model install|status|remove`,
//! `notes --json`, `update check|download`, `doctor`) run by the bundled
//! Python with no console window, their output handed over line by line, and
//! a Cancel the UI can press.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use super::env::{DEV_BUILD, is_withheld};

/// `CREATE_NO_WINDOW`: a console program started by the tray app opens no
/// console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What the UI presses to stop a running command; clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(pub Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Cancel::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Cancels by itself after `wait` (a deadline for a command that must
    /// not hang, such as `notes --json`).
    pub fn after(wait: Duration) -> Self {
        let c = Cancel::new();
        let flag = c.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            flag.cancel();
        });
        c
    }
}

/// The arguments before the subcommand: isolated, no bytecode, unbuffered,
/// the brain's CLI module (as the brain itself is started).
pub const PYTHON_ARGS: [&str; 5] = ["-I", "-B", "-u", "-m", "freefall.cli"];

/// The command for `exe` (the bundled python) running `freefall.cli args`:
/// no console, no inherited model keys or (release builds) test overrides,
/// `env` added, stdin closed.
pub fn cli_command(exe: &Path, args: &[&str], env: &[(String, String)]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(PYTHON_ARGS).args(args);
    withhold(&mut cmd, std::env::vars_os().map(|(k, _)| k), DEV_BUILD);
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_window(&mut cmd);
    cmd
}

/// Removes from `cmd` every name in `inherited` a brain command must not
/// get ([`is_withheld`]): model keys, and test overrides unless `dev`.
pub fn withhold(cmd: &mut Command, inherited: impl Iterator<Item = std::ffi::OsString>, dev: bool) {
    for k in inherited {
        if is_withheld(&k.to_string_lossy(), dev) {
            cmd.env_remove(k);
        }
    }
}

/// No console window for `cmd` (Windows only).
pub fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Hand every line of `stream` to `tx`; the thread ends with the stream.
pub fn pump_lines(stream: impl Read + Send + 'static, tx: Sender<String>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        while matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
            buf.clear();
            if tx.send(line).is_err() {
                return;
            }
        }
    })
}

/// Run `freefall.cli args` with the python at `exe` and wait for it. Every
/// line of stdout and stderr goes to `on_line` as it comes. Returns the exit
/// code (-1 when it had none); an Err when it could not start or was
/// cancelled (the process is killed then).
pub fn brain_cli(
    exe: &Path,
    args: &[&str],
    env: &[(String, String)],
    cancel: &Cancel,
    on_line: &mut dyn FnMut(&str),
) -> Result<i32, String> {
    run_lines(cli_command(exe, args, env), cancel, on_line)
}

/// [`brain_cli`] for a command built by the caller (stdout and stderr piped).
pub fn run_lines(mut cmd: Command, cancel: &Cancel, on_line: &mut dyn FnMut(&str)) -> Result<i32, String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {program}: {e}"))?;
    #[cfg(windows)]
    let _job = super::win_job::Job::for_child(&child).ok();
    let (tx, rx) = channel();
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(pump_lines(out, tx.clone()));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(pump_lines(err, tx.clone()));
    }
    drop(tx);
    loop {
        if cancel.is_cancelled() {
            // The readers end with the streams: a grandchild still holding
            // them (no job object yet) must not keep Cancel waiting.
            let _ = child.kill();
            let _ = child.wait();
            drop(readers);
            return Err("cancelled".into());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => on_line(&line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // Both streams ended: the process is ending too (or closed them).
    loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                for r in readers {
                    let _ = r.join();
                }
                return Ok(status.code().unwrap_or(-1));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("{program}: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::logs::tests::scratch;

    #[test]
    fn a_deadline_cancels_by_itself() {
        let c = Cancel::after(Duration::from_millis(10));
        let start = std::time::Instant::now();
        while !c.is_cancelled() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(c.is_cancelled());
    }

    /// A stand-in for the bundled python: a script that prints its own
    /// lines whatever its arguments, then exits with `code`. Windows runs
    /// it through [`brain_cli`]'s own command; elsewhere `sh` reads it (a
    /// script written and then executed by a threaded test binary can fail
    /// with "Text file busy"), through [`run_lines`].
    fn fake_cli(dir: &Path, lines: &[&str], code: i32, slow: bool, args: &[&str]) -> Command {
        #[cfg(windows)]
        {
            let path = dir.join("python.bat");
            let mut s = String::from("@echo off\r\n");
            for l in lines {
                s.push_str(&format!("echo {l}\r\n"));
            }
            s.push_str("echo to-stderr 1>&2\r\n");
            if slow {
                s.push_str("ping -n 30 127.0.0.1 >nul\r\n");
            }
            s.push_str(&format!("exit /b {code}\r\n"));
            std::fs::write(&path, s).unwrap();
            cli_command(&path, args, &[("X_TEST".into(), "1".into())])
        }
        #[cfg(not(windows))]
        {
            let path = dir.join("python.sh");
            let mut s = String::new();
            for l in lines {
                s.push_str(&format!("echo '{l}'\n"));
            }
            s.push_str("echo to-stderr >&2\n");
            if slow {
                s.push_str("sleep 30\n");
            }
            s.push_str(&format!("exit {code}\n"));
            std::fs::write(&path, s).unwrap();
            let mut cmd = Command::new("sh");
            cmd.arg(&path).args(args);
            cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            cmd
        }
    }

    #[test]
    fn lines_stream_and_the_exit_code_comes_back() {
        let dir = scratch("cli");
        let cmd = fake_cli(
            &dir,
            &["progress 10", "progress 100", "done"],
            3,
            false,
            &["speech-model", "status"],
        );
        let mut seen = Vec::new();
        let code = run_lines(cmd, &Cancel::new(), &mut |l| seen.push(l.to_string())).unwrap();
        assert_eq!(code, 3);
        let out: Vec<&str> = seen.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        for want in ["progress 10", "progress 100", "done", "to-stderr"] {
            assert!(out.contains(&want), "{want} in {out:?}");
        }
        let a = out.iter().position(|l| *l == "progress 10").unwrap();
        let b = out.iter().position(|l| *l == "done").unwrap();
        assert!(a < b, "stdout keeps its order");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_kills_the_command() {
        let dir = scratch("cancel");
        let cmd = fake_cli(&dir, &["started"], 0, true, &["update", "download"]);
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let start = std::time::Instant::now();
        let r = run_lines(cmd, &cancel, &mut |l| {
            if l.trim() == "started" {
                c2.cancel();
            }
        });
        assert_eq!(r, Err("cancelled".into()));
        assert!(start.elapsed() < Duration::from_secs(20), "not waited out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cli_command_is_the_brains_module_without_inherited_keys() {
        let cmd = cli_command(
            Path::new("python.exe"),
            &["notes", "--json"],
            &[("A".into(), "1".into())],
        );
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["-I", "-B", "-u", "-m", "freefall.cli", "notes", "--json"]);
        assert!(cmd.get_envs().any(|(k, v)| k == "A" && v.is_some()));
    }

    #[test]
    fn release_commands_withhold_keys_and_test_overrides() {
        let names = [
            "PATH",
            "OPENAI_API_KEY",
            "FREEFALL_UPDATE_TEST_FEED",
            "FREEFALL_UPDATE_TEST_KEYS",
            "FREEFALL_PROFILE",
        ];
        let removed = |dev: bool| {
            let mut cmd = Command::new("python.exe");
            withhold(&mut cmd, names.iter().map(std::ffi::OsString::from), dev);
            cmd.get_envs()
                .filter(|(_, v)| v.is_none())
                .map(|(k, _)| k.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let release = removed(false);
        for n in [
            "OPENAI_API_KEY",
            "FREEFALL_UPDATE_TEST_FEED",
            "FREEFALL_UPDATE_TEST_KEYS",
        ] {
            assert!(release.iter().any(|r| r.eq_ignore_ascii_case(n)), "{n} in {release:?}");
        }
        assert!(!release.iter().any(|r| r == "PATH" || r == "FREEFALL_PROFILE"));
        assert_eq!(removed(true), ["OPENAI_API_KEY"], "a dev build keeps its test feed");
    }

    #[test]
    fn a_missing_python_says_so() {
        let err = brain_cli(
            Path::new("freefall-no-such-python"),
            &["doctor"],
            &[],
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(err.starts_with("cannot start freefall-no-such-python"), "{err}");
        assert_eq!(PYTHON_ARGS[0], "-I");
    }
}
