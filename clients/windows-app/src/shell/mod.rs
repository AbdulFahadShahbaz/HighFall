//! P3 SHELL: the tray icon, the command box, the app model, global
//! shortcuts, notices, theme and the UI kit the other windows use.
//!
//! Every module has a pure, OS-neutral part (tested anywhere) and, where it
//! touches Win32, a `#[cfg(windows)]` part. The UI thread owns the
//! [`AppModel`]; host events arrive through [`ui_sink::WinUiSink`] (a queue
//! plus a posted message to the tray window), go through
//! [`AppModel::apply`], and the returned [`Effect`]s are routed by the
//! integrator (P0) to the overlay, voice and history.

pub mod app_model;
pub mod clipboard;
pub mod command_box;
pub mod feedback;
pub mod hotkeys;
pub mod icons;
pub mod modes;
pub mod notices;
pub mod notify;
pub mod shortcuts;
pub mod single_instance;
pub mod theme;
pub mod tray;
pub mod ui_kit;
pub mod ui_sink;

pub use app_model::{AppModel, Effect, ModelOffer, NowCard, RecentItem, Share, TrayState};
pub use command_box::popup_position;
pub use notices::notice_for_error;
pub use shortcuts::{conflict, default_talk, display, parse_chord, reserved};
