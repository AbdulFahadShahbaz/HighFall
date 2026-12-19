// No console window: a tray app (ignored off Windows).
#![windows_subsystem = "windows"]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(freefall_app::run(&args));
}
