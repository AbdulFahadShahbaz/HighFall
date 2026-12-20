//! The app's start-up state: the arguments and where the app keeps its
//! files. The running app's handles (vault, host, brain, model, overlay,
//! voice) are owned by the UI thread in `win_app`.

use crate::AppArgs;
use crate::store::{self, Paths};

pub struct AppContext {
    pub args: AppArgs,
    pub paths: Paths,
}

impl AppContext {
    pub fn new(args: AppArgs) -> Self {
        AppContext {
            args,
            paths: store::paths(),
        }
    }
}
