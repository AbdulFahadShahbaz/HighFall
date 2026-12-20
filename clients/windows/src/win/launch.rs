//! `open "App or folder"` on Windows (F31, W-OPEN). What the name means is
//! decided by the pure `launch_match` (links, folder paths, folder names,
//! then a Start menu app by `best_match`); this file only reads the system
//! and launches:
//!
//! - Start menu apps: the AppsFolder (SHGetKnownFolderItem), every item's
//!   display name and parsing name (an AppUserModelID or a program path).
//!   A Store app opens through IApplicationActivationManager (which names
//!   its process); every other app through `shell:AppsFolder\<id>`.
//! - Folders: an existing folder only (never a file or a program), always
//!   in File Explorer (the `explore` verb), never the folder's handler.
//! - Links: http, https and mailto only, through the default handler.
//!
//! Only a resolved candidate, folder or checked link reaches the shell:
//! never the model's text as such. Background mode opens without
//! activating (SW_SHOWNOACTIVATE); Drive lets the app come forward and
//! reports `opened_app` only when it did.
//!
//! The shell wants a single-threaded apartment, and the session worker is
//! MTA, so each open runs on its own short-lived STA thread, at most
//! `OPEN_TIMEOUT` (as the Mac app's 5 s); after that it is `open_timeout`.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{OpenResult, Opener};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_Documents,
    FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Public, FOLDERID_Videos,
    IApplicationActivationManager, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
    SHGetKnownFolderPath, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, GetForegroundWindow, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
};
use windows::core::{GUID, HSTRING, PWSTR, w};

use super::probe;
use crate::launch_match::{self, Candidate, KnownFolder, OPEN_NOT_FOUND, OpenKind, OpenPlan};

/// How long one open may take (the shell can hang on a slow handler).
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
/// How long Drive waits for the opened app to come to the front.
pub const FRONT_WAIT: Duration = Duration::from_secs(2);
/// The Start menu list is read again after this long.
pub const APPS_TTL: Duration = Duration::from_secs(60);

type AppsCache = Arc<Mutex<Option<(Instant, Vec<Candidate>)>>>;

#[derive(Debug, Default, Clone)]
pub struct WinOpener {
    apps: AppsCache,
}

impl WinOpener {
    pub fn new() -> Self {
        WinOpener::default()
    }
}

impl Opener for WinOpener {
    fn open(&mut self, name: &str, background: bool) -> Result<OpenResult, String> {
        let name = name.to_string();
        let apps = self.apps.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("freefall-open".into())
            .spawn(move || {
                // SAFETY: this thread's own apartment, undone below.
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
                let r = open_now(&name, background, &apps);
                if com {
                    // SAFETY: pairs with the successful CoInitializeEx above.
                    unsafe { CoUninitialize() };
                }
                let _ = tx.send(r);
            })
            .map_err(|e| format!("open_failed: {e}"))?;
        rx.recv_timeout(OPEN_TIMEOUT)
            .unwrap_or_else(|_| Err("open_timeout".into()))
    }
}

fn open_now(name: &str, background: bool, apps: &AppsCache) -> Result<OpenResult, String> {
    let home = known_folder(KnownFolder::Home)
        .or_else(|| std::env::var("USERPROFILE").ok())
        .unwrap_or_default();
    match launch_match::plan_open(name, &home).map_err(String::from)? {
        OpenPlan::Link { url, draft } => {
            shell_open(w!("open"), &url, background)?;
            Ok(OpenResult {
                kind: if draft { "draft" } else { "url" },
                opened_app: None,
                via: "shell",
            })
        }
        OpenPlan::Path(path) => open_folder(&path, background),
        OpenPlan::Known(k) => open_folder(&known_folder(k).ok_or(OPEN_NOT_FOUND)?, background),
        OpenPlan::App(query) => {
            let list = app_list(apps)?;
            let c = launch_match::best_match(&query, &list).ok_or(OPEN_NOT_FOUND)?.clone();
            open_app(&c, background)
        }
    }
}

fn open_folder(path: &str, background: bool) -> Result<OpenResult, String> {
    // An existing folder only: never a file, never a program.
    if !std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false) {
        return Err(OPEN_NOT_FOUND.into());
    }
    shell_open(w!("explore"), path, background)?;
    Ok(OpenResult {
        kind: "folder",
        opened_app: None,
        via: "shell",
    })
}

fn open_app(c: &Candidate, background: bool) -> Result<OpenResult, String> {
    debug_assert_eq!(c.kind, OpenKind::App);
    let before = foreground();
    let mut pid = None;
    if !background {
        // SAFETY: lets the app we start take the foreground (Drive only).
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
    if !background && launch_match::is_package_app_id(&c.id) {
        // SAFETY: COM is initialized (STA) on this thread; the manager is
        // released when it drops.
        let started = unsafe {
            windows::Win32::System::Com::CoCreateInstance::<_, IApplicationActivationManager>(
                &ApplicationActivationManager,
                None,
                windows::Win32::System::Com::CLSCTX_LOCAL_SERVER,
            )
            .and_then(|m| m.ActivateApplication(&HSTRING::from(c.id.as_str()), None, AO_NONE))
        };
        match started {
            Ok(p) => pid = Some(p),
            Err(_) => shell_open(w!("open"), &format!("shell:AppsFolder\\{}", c.id), background)?,
        }
    } else {
        shell_open(w!("open"), &format!("shell:AppsFolder\\{}", c.id), background)?;
    }
    let opened_app = (!background && came_forward(before, pid, launch_match::exe_of_app_id(&c.id).as_deref()))
        .then(|| c.name.clone());
    Ok(OpenResult {
        kind: "app",
        opened_app,
        via: "shell",
    })
}

fn foreground() -> isize {
    // SAFETY: no arguments; a null window is fine.
    unsafe { GetForegroundWindow() }.0 as isize
}

/// Whether a window of the started app is now in front: its process, or a
/// process of its executable, within `FRONT_WAIT`.
fn came_forward(before: isize, pid: Option<u32>, exe: Option<&str>) -> bool {
    let deadline = Instant::now() + FRONT_WAIT;
    loop {
        let now = foreground();
        if now != 0 {
            let fpid = probe::pid_of(probe::hwnd(now));
            let by_pid = pid.is_some_and(|p| p == fpid);
            let by_exe = exe.is_some_and(|e| {
                probe::image_path(fpid)
                    .map(|path| path.rsplit(['\\', '/']).next().unwrap_or("").eq_ignore_ascii_case(e))
                    .unwrap_or(false)
            });
            if by_pid || (by_exe && (now != before || pid.is_none())) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn shell_open(verb: windows::core::PCWSTR, file: &str, background: bool) -> Result<(), String> {
    let show = if background { SW_SHOWNOACTIVATE } else { SW_SHOWNORMAL };
    // SAFETY: valid wide strings for the call's duration.
    let h = unsafe { ShellExecuteW(None, verb, &HSTRING::from(file), None, None, show) };
    // ShellExecute's old contract: a value above 32 is success.
    if h.0 as isize > 32 {
        Ok(())
    } else {
        Err(match h.0 as isize {
            2 | 3 => OPEN_NOT_FOUND.to_string(),
            _ => "open_failed".to_string(),
        })
    }
}

fn folder_id(k: KnownFolder) -> GUID {
    match k {
        KnownFolder::Home => FOLDERID_Profile,
        KnownFolder::Desktop => FOLDERID_Desktop,
        KnownFolder::Documents => FOLDERID_Documents,
        KnownFolder::Downloads => FOLDERID_Downloads,
        KnownFolder::Pictures => FOLDERID_Pictures,
        KnownFolder::Music => FOLDERID_Music,
        KnownFolder::Videos => FOLDERID_Videos,
        KnownFolder::Public => FOLDERID_Public,
    }
}

/// The folder's path, or None when this user has none.
pub fn known_folder(k: KnownFolder) -> Option<String> {
    // SAFETY: the returned string is freed with CoTaskMemFree as documented.
    unsafe {
        let p = SHGetKnownFolderPath(&folder_id(k), KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

fn app_list(cache: &AppsCache) -> Result<Vec<Candidate>, String> {
    if let Ok(g) = cache.lock()
        && let Some((at, list)) = g.as_ref()
        && at.elapsed() < APPS_TTL
    {
        return Ok(list.clone());
    }
    let list = start_menu_apps()?;
    if let Ok(mut g) = cache.lock() {
        *g = Some((Instant::now(), list.clone()));
    }
    Ok(list)
}

fn item_name(item: &IShellItem, how: SIGDN) -> Option<String> {
    // SAFETY: the returned string is freed with CoTaskMemFree as documented.
    unsafe {
        let p: PWSTR = item.GetDisplayName(how).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Every app of the Start menu's AppsFolder: display name and parsing name.
pub fn start_menu_apps() -> Result<Vec<Candidate>, String> {
    let mut out = Vec::new();
    // SAFETY: COM is initialized on this thread; every object is released
    // when it drops.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("open: apps folder: {e}"))?;
        let items: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(|e| format!("open: apps folder items: {e}"))?;
        for _ in 0..5000 {
            let mut one: [Option<IShellItem>; 1] = [None];
            let mut got = 0u32;
            if items.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(item) = one[0].take() else { break };
            if let (Some(name), Some(id)) = (
                item_name(&item, SIGDN_NORMALDISPLAY),
                item_name(&item, SIGDN_PARENTRELATIVEPARSING),
            ) && !name.is_empty()
                && !id.is_empty()
            {
                out.push(Candidate {
                    name,
                    kind: OpenKind::App,
                    id,
                });
            }
        }
    }
    Ok(out)
}
