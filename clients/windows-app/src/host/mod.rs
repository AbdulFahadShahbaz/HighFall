//! P1 HOST: the session worker, the brain manager and the subprocess
//! runner (WINDOWS_APP_PLAN.md section 2).
//!
//! - [`worker`]: [`Host`], the thread that owns the session (`Client` is not
//!   Send) and serves many tasks; HostCommand in, HostEvent out.
//! - [`factory`]: how a session is opened ([`SessionFactory`]); the Windows
//!   one is `win_factory::WinFactory`.
//! - [`hooks_owner`]: the input hooks, started once at app startup and
//!   reused by every session.
//! - [`cadence`], [`reconnect`], [`state_poll`]: when to look, when to
//!   retry, when `client.state` changed.
//! - [`consent_bridge`]: the disclosure before the first frame.
//! - [`brain_manager`], [`env`], [`logs`]: the bundled brain, its keys and
//!   its log.
//! - [`subproc`]: the brain's one-shot commands (`speech-model`, `notes`,
//!   `update`, `doctor`).
//! - [`jobs`]: the tray app's background jobs, whose completion always
//!   reaches the UI thread.
//!
//! Everything but the `win_*` files is OS-neutral and tested with fakes.

pub mod brain_manager;
pub mod cadence;
pub mod consent_bridge;
pub mod env;
pub mod factory;
pub mod hooks_owner;
pub mod jobs;
pub mod logs;
pub mod reconnect;
pub mod state_poll;
pub mod subproc;
pub mod worker;

#[cfg(windows)]
pub mod win_factory;
#[cfg(windows)]
pub mod win_job;
#[cfg(windows)]
pub mod win_state;

pub use brain_manager::{BrainManager, BrainSpec, change_kind};
pub use cadence::Cadence;
pub use consent_bridge::{ConsentAsker, FixedAnswer, channel_asker};
pub use env::child_env;
pub use factory::{Opened, SessionFactory};
pub use logs::RotatingLog;
pub use reconnect::{Backoff, plain_reason};
pub use state_poll::diff_state;
pub use subproc::{Cancel, brain_cli};
pub use worker::{Host, HostHandle, HostOptions, Worker};
