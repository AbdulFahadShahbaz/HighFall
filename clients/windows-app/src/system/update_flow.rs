//! The update flow (F20) as a pure state machine over [`super::updates`]:
//! what the tray item says, what a click, the daily timer, a finished
//! check, the user's answers, the download and the install lead to. As the
//! Mac's UpdateController: a click checks; a newer release asks "Download?"
//! (Later is the default); a verified download asks "Restart and install?";
//! the daily check (off by default) only tells; nothing is installed while
//! anything is under way.
//!
//! The UI carries out each [`UpdateAct`] (a job thread for the check and
//! the download, a Yes/No box for the questions, `prepare_install` on a
//! job thread and `finish_install` for the install) and feeds the outcome back. Tests drive it with fakes.

use super::updates::{
    INSTALL_UNDER_WAY, Offer, Phase, STOP_TASK_FIRST, Trigger, UpdateInfo, menu_enabled, menu_title, next, percent,
    should_check,
};

/// What the UI does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAct {
    None,
    /// Run `update check` off the UI thread, then [`UpdateFlow::checked`].
    Check,
    /// Ask [`super::updates::download_question`], then
    /// [`UpdateFlow::answer_download`].
    AskDownload(Offer),
    /// Run `update download` off the UI thread (progress to
    /// [`UpdateFlow::progress`]), then [`UpdateFlow::downloaded`].
    Download(Offer),
    /// Ask [`super::updates::restart_question`], then
    /// [`UpdateFlow::answer_restart`].
    AskRestart(Offer),
    /// `prepare_install` on a job thread (gate, signature, staging), then
    /// `finish_install` (the gate again, msiexec after exit); on Ok the app
    /// quits, else [`UpdateFlow::install_failed`] (after
    /// [`UpdateFlow::install_staged`] when the file was already kept).
    Install(Offer),
    /// Show this line.
    Tell(String),
}

/// Where the flow is, and why the last check ran.
#[derive(Debug, Clone)]
pub struct UpdateFlow {
    phase: Phase,
    trigger: Trigger,
    /// The offer being installed (Phase::Installing carries none).
    installing: Option<Offer>,
    /// A question (Download? / Restart and install?) is on screen: a
    /// click does not open a second one.
    asking: bool,
}

impl Default for UpdateFlow {
    fn default() -> Self {
        UpdateFlow {
            phase: Phase::Idle,
            trigger: Trigger::User,
            installing: None,
            asking: false,
        }
    }
}

impl UpdateFlow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// The tray item's title and whether it can be clicked (not while its
    /// question is on screen).
    pub fn menu(&self) -> (String, bool) {
        (menu_title(&self.phase), menu_enabled(&self.phase) && !self.asking)
    }

    /// A question is on screen.
    pub fn asking(&self) -> bool {
        self.asking
    }

    /// `act` asks a question: no second one until it is answered.
    fn ask(&mut self, act: UpdateAct) -> UpdateAct {
        self.asking = true;
        act
    }

    /// The tray item (or Settings > Check for updates) was clicked.
    pub fn clicked(&mut self) -> UpdateAct {
        if self.asking {
            return UpdateAct::None;
        }
        match &self.phase {
            Phase::Idle => {
                self.phase = Phase::Checking;
                self.trigger = Trigger::User;
                UpdateAct::Check
            }
            Phase::Available(o) => {
                let o = o.clone();
                self.ask(UpdateAct::AskDownload(o))
            }
            Phase::Ready(o) => {
                let o = o.clone();
                self.ask(UpdateAct::AskRestart(o))
            }
            Phase::Checking | Phase::Downloading(..) | Phase::Installing => UpdateAct::None,
        }
    }

    /// The slow timer: a daily check when the user opted in and a day has
    /// passed since the last one (`last_s`, Unix seconds).
    pub fn daily(&mut self, opt_in: bool, last_s: Option<u64>, now_s: u64) -> UpdateAct {
        if self.phase != Phase::Idle || !should_check(Trigger::Daily, opt_in, last_s, now_s) {
            return UpdateAct::None;
        }
        self.phase = Phase::Checking;
        self.trigger = Trigger::Daily;
        UpdateAct::Check
    }

    /// The check finished.
    pub fn checked(&mut self, info: UpdateInfo) -> UpdateAct {
        if self.phase != Phase::Checking {
            return UpdateAct::None;
        }
        let what = next(&info, self.trigger);
        match (what, info) {
            (super::updates::Next::AskToDownload, UpdateInfo::Available(o)) => {
                self.phase = Phase::Available(o.clone());
                self.ask(UpdateAct::AskDownload(o))
            }
            (super::updates::Next::AskToDownload, UpdateInfo::Downloaded(o)) => {
                self.phase = Phase::Ready(o.clone());
                self.ask(UpdateAct::AskRestart(o))
            }
            (super::updates::Next::NotifyOnly, UpdateInfo::Available(o)) => {
                let line = format!(
                    "Freefall {} is available. Choose Download in the tray menu to get it.",
                    o.version
                );
                self.phase = Phase::Available(o);
                UpdateAct::Tell(line)
            }
            (super::updates::Next::TellUser(m), _) => {
                self.phase = Phase::Idle;
                UpdateAct::Tell(m)
            }
            _ => {
                self.phase = Phase::Idle;
                UpdateAct::None
            }
        }
    }

    /// The answer to "Download?" (No: Later; the item keeps the offer).
    pub fn answer_download(&mut self, yes: bool) -> UpdateAct {
        self.asking = false;
        match &self.phase {
            Phase::Available(o) if yes => {
                let o = o.clone();
                self.phase = Phase::Downloading(o.clone(), 0);
                UpdateAct::Download(o)
            }
            _ => UpdateAct::None,
        }
    }

    /// Download progress; true when the menu title changed.
    pub fn progress(&mut self, done: u64, total: u64) -> bool {
        if let Phase::Downloading(o, pct) = &self.phase {
            let p = percent(done, total);
            if p != *pct {
                self.phase = Phase::Downloading(o.clone(), p);
                return true;
            }
        }
        false
    }

    /// The download finished: a verified file asks to restart; anything
    /// else says why and goes back to the offer.
    pub fn downloaded(&mut self, info: UpdateInfo) -> UpdateAct {
        let Phase::Downloading(offer, _) = &self.phase else {
            return UpdateAct::None;
        };
        let offer = offer.clone();
        match info {
            UpdateInfo::Downloaded(o) => {
                self.phase = Phase::Ready(o.clone());
                self.ask(UpdateAct::AskRestart(o))
            }
            UpdateInfo::Failed { message, .. } | UpdateInfo::NoKey { message, .. } => {
                self.phase = Phase::Available(offer);
                UpdateAct::Tell(message)
            }
            UpdateInfo::UpToDate(m) | UpdateInfo::NoBuild(m) => {
                self.phase = Phase::Idle;
                UpdateAct::Tell(m)
            }
            UpdateInfo::Available(_) => {
                self.phase = Phase::Available(offer);
                UpdateAct::Tell("The download did not finish. Try again later.".into())
            }
        }
    }

    /// The answer to "Restart and install?" (No: Later; the item then says
    /// "Restart to Install").
    pub fn answer_restart(&mut self, yes: bool) -> UpdateAct {
        self.asking = false;
        match &self.phase {
            Phase::Ready(o) if yes => {
                let o = o.clone();
                self.installing = Some(o.clone());
                self.phase = Phase::Installing;
                UpdateAct::Install(o)
            }
            _ => UpdateAct::None,
        }
    }

    /// The installer being installed now sits at `msi` (staged, kept in
    /// the Updates folder): an install put off after this starts from it.
    pub fn install_staged(&mut self, msi: &str) {
        if let Some(o) = self.installing.as_mut() {
            o.path = Some(msi.to_string());
        }
    }

    /// The install did not start: a task under way (or another install
    /// being checked) keeps the download ready for later; a refused
    /// signature or a lost file starts over.
    pub fn install_failed(&mut self, why: &str) -> UpdateAct {
        let offer = self.installing.take();
        self.phase = match offer {
            Some(o) if why == STOP_TASK_FIRST || why == INSTALL_UNDER_WAY => Phase::Ready(o),
            _ => Phase::Idle,
        };
        UpdateAct::Tell(why.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::super::updates::{Asset, Busy, Installer, RunningSigner, install_downloaded};
    use super::*;

    fn offer(path: Option<&str>) -> Offer {
        Offer {
            current: "0.3.0".into(),
            version: "0.4.0".into(),
            tag: "v0.4.0".into(),
            notes_url: None,
            releases_url: None,
            asset: Asset {
                name: "Freefall-0.4.0.msi".into(),
                size: 50_000_000,
                sha256: "a".repeat(64),
                publisher: Some("Freefall Project".into()),
            },
            path: path.map(str::to_string),
        }
    }

    #[test]
    fn a_click_checks_asks_downloads_asks_and_installs() {
        let mut f = UpdateFlow::new();
        assert_eq!(f.menu(), ("Check for Updates…".to_string(), true));
        assert_eq!(f.clicked(), UpdateAct::Check);
        assert!(!f.menu().1, "no second check while one runs");
        assert_eq!(f.clicked(), UpdateAct::None);
        let o = offer(None);
        assert_eq!(
            f.checked(UpdateInfo::Available(o.clone())),
            UpdateAct::AskDownload(o.clone())
        );
        // Later: the item offers the download.
        assert_eq!(f.answer_download(false), UpdateAct::None);
        assert_eq!(f.menu().0, "Download Freefall 0.4.0…");
        assert_eq!(f.clicked(), UpdateAct::AskDownload(o.clone()));
        assert_eq!(f.answer_download(true), UpdateAct::Download(o.clone()));
        assert!(f.progress(25, 100));
        assert!(!f.progress(25, 100));
        assert_eq!(f.menu(), ("Downloading Freefall 0.4.0… 25%".to_string(), false));
        let d = offer(Some("C:\\Updates\\download\\Freefall-0.4.0.msi"));
        assert_eq!(
            f.downloaded(UpdateInfo::Downloaded(d.clone())),
            UpdateAct::AskRestart(d.clone())
        );
        assert_eq!(f.answer_restart(false), UpdateAct::None);
        assert_eq!(f.menu().0, "Restart to Install Freefall 0.4.0…");
        assert_eq!(f.clicked(), UpdateAct::AskRestart(d.clone()));
        assert_eq!(f.answer_restart(true), UpdateAct::Install(d.clone()));
        // A task under way: the download stays ready.
        assert_eq!(
            f.install_failed(STOP_TASK_FIRST),
            UpdateAct::Tell(STOP_TASK_FIRST.into())
        );
        assert_eq!(f.phase(), &Phase::Ready(d.clone()));
        assert_eq!(f.clicked(), UpdateAct::AskRestart(d.clone()));
        assert_eq!(f.answer_restart(true), UpdateAct::Install(d.clone()));
        assert_eq!(f.clicked(), UpdateAct::None, "no second install while one is checked");
        // Put off after staging (a task started during the signature
        // check): the next try starts from the kept file.
        let kept = "C:\\Updates\\kept\\0.4.0.msi";
        f.install_staged(kept);
        f.install_failed(STOP_TASK_FIRST);
        let k = offer(Some(kept));
        assert_eq!(f.phase(), &Phase::Ready(k.clone()));
        // A rollback being checked puts it off too.
        assert_eq!(f.answer_restart(true), UpdateAct::Install(k.clone()));
        f.install_failed(INSTALL_UNDER_WAY);
        assert_eq!(f.phase(), &Phase::Ready(k.clone()));
        assert_eq!(f.answer_restart(true), UpdateAct::Install(k));
        // A refused signature starts over.
        assert!(matches!(f.install_failed("not signed"), UpdateAct::Tell(_)));
        assert_eq!(f.phase(), &Phase::Idle);
    }

    #[test]
    fn up_to_date_and_failures_are_said_and_the_daily_check_only_tells() {
        let mut f = UpdateFlow::new();
        f.clicked();
        assert_eq!(
            f.checked(UpdateInfo::UpToDate("Freefall is up to date.".into())),
            UpdateAct::Tell("Freefall is up to date.".into())
        );
        assert_eq!(f.phase(), &Phase::Idle);
        // Off by default; on, at most once a day.
        assert_eq!(f.daily(false, None, 100_000), UpdateAct::None);
        assert_eq!(f.daily(true, Some(100_000 - 3600), 100_000), UpdateAct::None);
        assert_eq!(f.daily(true, Some(0), 100_000), UpdateAct::Check);
        // Quiet when there is nothing new; a newer release is only told.
        assert_eq!(f.checked(UpdateInfo::UpToDate("x".into())), UpdateAct::None);
        f.daily(true, None, 200_000);
        assert!(matches!(f.checked(UpdateInfo::Available(offer(None))), UpdateAct::Tell(l) if l.contains("0.4.0")));
        assert_eq!(f.phase(), &Phase::Available(offer(None)));
        // A failed download goes back to the offer.
        f.answer_download(true);
        let failed = UpdateInfo::Failed {
            message: "The download did not finish. Try again later.".into(),
            releases_url: None,
        };
        assert!(matches!(f.downloaded(failed), UpdateAct::Tell(_)));
        assert_eq!(f.phase(), &Phase::Available(offer(None)));
    }

    #[test]
    fn the_install_runs_only_through_the_gate_and_the_signature() {
        let dir = std::env::temp_dir().join(format!("ff-update-flow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inst = Installer::new(&dir);
        std::fs::create_dir_all(inst.downloads_dir()).unwrap();
        let msi = inst.downloads_dir().join("Freefall-0.4.0.msi");
        std::fs::write(&msi, b"msi").unwrap();
        let o = offer(Some(&msi.display().to_string()));
        let mut scheduled = vec![];
        let busy = Busy {
            task: true,
            ..Busy::default()
        };
        let mut ok_sig = |_: &std::path::Path, _: &str| Ok(());
        let r = install_downloaded(&o, busy, &inst, &RunningSigner::Unsigned, &mut ok_sig, &mut |p, _| {
            scheduled.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(r.unwrap_err(), STOP_TASK_FIRST);
        let mut bad_sig = |_: &std::path::Path, _: &str| Err("not signed by Freefall Project".to_string());
        let r = install_downloaded(
            &o,
            Busy::default(),
            &inst,
            &RunningSigner::Unsigned,
            &mut bad_sig,
            &mut |p, _| {
                scheduled.push(p.to_path_buf());
                Ok(())
            },
        );
        assert!(r.is_err());
        assert!(scheduled.is_empty(), "nothing runs without the gate and the signature");
        let r = install_downloaded(
            &o,
            Busy::default(),
            &inst,
            &RunningSigner::Unsigned,
            &mut ok_sig,
            &mut |p, _| {
                scheduled.push(p.to_path_buf());
                Ok(())
            },
        );
        assert_eq!(r.unwrap().version, "0.4.0");
        assert_eq!(scheduled.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_question_on_screen_is_not_asked_twice() {
        let mut f = UpdateFlow::new();
        let o = offer(None);
        assert_eq!(f.clicked(), UpdateAct::Check);
        assert_eq!(
            f.checked(UpdateInfo::Available(o.clone())),
            UpdateAct::AskDownload(o.clone())
        );
        assert!(f.asking());
        assert_eq!(f.clicked(), UpdateAct::None, "Check for updates again: no second box");
        assert!(!f.menu().1, "the tray item waits for the answer");
        assert_eq!(f.answer_download(true), UpdateAct::Download(o.clone()));
        assert!(!f.asking());
        let downloaded = offer(Some("C:/u/Freefall-0.4.0.msi"));
        assert_eq!(
            f.downloaded(UpdateInfo::Downloaded(downloaded.clone())),
            UpdateAct::AskRestart(downloaded.clone())
        );
        assert_eq!(f.clicked(), UpdateAct::None);
        assert_eq!(f.answer_restart(false), UpdateAct::None, "Later");
        assert!(f.menu().1);
        assert_eq!(f.clicked(), UpdateAct::AskRestart(downloaded.clone()));
        assert_eq!(f.clicked(), UpdateAct::None);
        assert_eq!(f.answer_restart(true), UpdateAct::Install(downloaded));
    }
}
