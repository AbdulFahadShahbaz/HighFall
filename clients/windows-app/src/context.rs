//! The app's shared state, built once in `run` and handed to the packages.
//! Phase A holds the arguments and the settings (defaults); phase B (P0)
//! adds the vault, host, brain, model, overlay and voice handles once their
//! packages exist.

use crate::AppArgs;
use crate::contracts::AppSettings;

pub struct AppContext {
    pub args: AppArgs,
    pub settings: AppSettings,
}

impl AppContext {
    pub fn new(args: AppArgs) -> Self {
        AppContext {
            args,
            settings: AppSettings::default(),
        }
    }
}
