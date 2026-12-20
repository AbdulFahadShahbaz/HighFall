//! Freefall tray app for Windows (freefall-app.exe): the Mac app's
//! features on the Windows client core. See WINDOWS_APP_PLAN.md.
//!
//! Packages (disjoint files, one owner each; they meet in [`contracts`]):
//! - [`host`] (P1): session worker, brain manager, subprocess runner.
//! - [`store`] (P2): settings, vault, history, memory, models, report.
//! - [`shell`] (P3): tray, command box, app model, hotkeys, notices, theme.
//! - [`pages`] (P4): settings, history, onboarding, disclosure, pickers.
//! - [`overlay`] (P5): companion, flight, confirm pill, drawing.
//! - [`voice`] (P6): microphone, push to talk, speech out, Live.
//! - [`system`] (P7): open launcher, clipboard, password mask, updates.
//!
//! Pure logic is OS-neutral and tested on any OS; Win32 code is behind
//! `#[cfg(windows)]`.

pub mod app;
pub mod context;
pub mod contracts;
pub mod host;
pub mod overlay;
pub mod pages;
pub mod shell;
pub mod store;
pub mod system;
pub mod voice;
#[cfg(windows)]
mod win_app;

/// The name sent in session.create.
pub const CLIENT_NAME: &str = concat!(
    "freefall-app/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// Command-line switches of freefall-app.exe.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppArgs {
    /// Started at sign-in: stay in the tray, show nothing.
    pub background: bool,
    /// `--self-test DIR`: isolated run that writes DIR/result.json (P7).
    pub self_test: Option<String>,
    /// `--shot NAME`: render a page to an image (P7).
    pub shot: Option<String>,
}

pub fn parse_args(args: &[String]) -> Result<AppArgs, String> {
    let mut a = AppArgs::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--background" => a.background = true,
            "--self-test" => a.self_test = Some(it.next().ok_or("--self-test needs a folder")?.clone()),
            "--shot" => a.shot = Some(it.next().ok_or("--shot needs a name")?.clone()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(a)
}

/// The app: the self-test (isolated, before anything that touches the
/// desktop), then the tray app on Windows. Off Windows there is no UI and
/// only the self-test runs.
pub fn run(args: &[String]) -> i32 {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(_) => return 2,
    };
    if let Some(dir) = &a.self_test {
        return system::run_self_test(std::path::Path::new(dir));
    }
    let ctx = context::AppContext::new(a);
    #[cfg(windows)]
    {
        win_app::run(ctx, args)
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        eprintln!("freefall-app runs on Windows; use the freefall command elsewhere.");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_parse() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_args(&[]).unwrap(), AppArgs::default());
        let a = parse_args(&s(&["--background", "--self-test", "D:/x", "--shot", "settings"])).unwrap();
        assert!(a.background);
        assert_eq!(a.self_test.as_deref(), Some("D:/x"));
        assert_eq!(a.shot.as_deref(), Some("settings"));
        assert!(parse_args(&s(&["--self-test"])).is_err());
        assert!(parse_args(&s(&["--nope"])).is_err());
        assert!(CLIENT_NAME.starts_with("freefall-app/"));
    }
}
