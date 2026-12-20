//! Job objects (F03): the brain and every brain command run in a job with
//! KILL_ON_JOB_CLOSE, so they die with the app even after a crash, and a
//! cancelled command takes its children with it.
//!
//! An interactive sign-in (`codex login`) may open the user's browser as
//! its own child, inside its job: [`Job::end_all_but_windows`] then ends
//! the command and its console helpers but leaves window apps running,
//! and [`Job::keep_on_close`] lets them outlive the job.
//!
//! Off Windows [`Job::new`] fails and callers go on without a job:
//! `FREEFALL_EXIT_WITH_APP` (stdin closes when the app exits, even on a
//! crash) still stops the brain.

#[cfg(windows)]
mod real {
    use std::process::Child;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };
    use windows::core::{PCWSTR, PWSTR};

    /// A job whose processes all end when it is closed (dropped).
    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}

    impl Job {
        pub fn new() -> Result<Job, String> {
            // SAFETY: a plain Win32 call; the handle is owned by `job` at once.
            let h = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(|e| format!("job: {e}"))?;
            let job = Job(h);
            job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            Ok(job)
        }

        fn set_limits(&self, flags: JOB_OBJECT_LIMIT) -> Result<(), String> {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: our own job handle and a struct of the size given.
            unsafe {
                SetInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }
            .map_err(|e| format!("job: {e}"))
        }

        /// What is still in the job when it is closed keeps running (no
        /// more KILL_ON_JOB_CLOSE).
        pub fn keep_on_close(&self) {
            let _ = self.set_limits(JOB_OBJECT_LIMIT(0));
        }

        /// The ids of the processes in the job now (a browser restoring a
        /// large session can bring many: the list grows to hold them).
        fn pids(&self) -> Vec<u32> {
            let header = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
            let mut cap = 256usize;
            loop {
                // usize-aligned room for the header and `cap` ids.
                let mut buf = vec![0usize; header + cap];
                let list = buf.as_mut_ptr() as *mut JOBOBJECT_BASIC_PROCESS_ID_LIST;
                // SAFETY: our own job handle; the buffer is as large as said
                // and aligned for the header, the ids following it.
                let ok = unsafe {
                    QueryInformationJobObject(
                        Some(self.0),
                        JobObjectBasicProcessIdList,
                        list as *mut core::ffi::c_void,
                        (buf.len() * size_of::<usize>()) as u32,
                        None,
                    )
                }
                .is_ok();
                // SAFETY: the header sits at the start of `buf`.
                let (assigned, listed) = unsafe {
                    (
                        (*list).NumberOfAssignedProcesses as usize,
                        (*list).NumberOfProcessIdsInList as usize,
                    )
                };
                if !ok && assigned > cap && cap < 1 << 16 {
                    cap = assigned + 64;
                    continue;
                }
                return buf[header..header + listed.min(cap)]
                    .iter()
                    .map(|&id| id as u32)
                    .collect();
            }
        }

        /// Ends every process in the job except window apps
        /// ([`super::spared`]: a browser the command opened, say); a
        /// process whose program cannot be read is ended too. Passes again
        /// while a pass ended something (a helper started meanwhile).
        pub fn end_all_but_windows(&self) {
            for _ in 0..4 {
                let mut ended = false;
                for pid in self.pids() {
                    // SAFETY: a handle opened here and closed below.
                    let Ok(h) =
                        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, pid) })
                    else {
                        continue;
                    };
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    // SAFETY: `buf` holds `len` UTF-16 units.
                    let image =
                        unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }
                            .ok()
                            .map(|()| String::from_utf16_lossy(&buf[..len as usize]));
                    if !super::spared(image.and_then(|p| super::image_subsystem(std::path::Path::new(&p)))) {
                        // SAFETY: a process handle with PROCESS_TERMINATE.
                        ended |= unsafe { TerminateProcess(h, 1) }.is_ok();
                    }
                    // SAFETY: opened above, closed once.
                    let _ = unsafe { CloseHandle(h) };
                }
                if !ended {
                    break;
                }
            }
        }

        /// A new job holding `child`.
        pub fn for_child(child: &Child) -> Result<Job, String> {
            let job = Job::new()?;
            job.assign(child)?;
            Ok(job)
        }

        pub fn assign(&self, child: &Child) -> Result<(), String> {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the child's process handle is valid while `child` lives.
            unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }.map_err(|e| format!("job: {e}"))
        }

        /// End every process in the job now.
        pub fn terminate(&self) {
            // SAFETY: our own job handle.
            let _ = unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closed once; KILL_ON_JOB_CLOSE ends what is left.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(windows)]
pub use real::Job;

/// IMAGE_SUBSYSTEM_WINDOWS_GUI: a program with windows, not a console one.
pub const SUBSYSTEM_GUI: u16 = 2;
/// IMAGE_SUBSYSTEM_WINDOWS_CUI: a console program.
pub const SUBSYSTEM_CONSOLE: u16 = 3;

/// The Subsystem field of a PE image (`head`: its first bytes): where the
/// PE header says, at the same place in PE32 and PE32+ optional headers.
pub fn pe_subsystem(head: &[u8]) -> Option<u16> {
    if head.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(head.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if head.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let at = pe.checked_add(24 + 68)?;
    Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?))
}

/// [`pe_subsystem`] of the program at `path`.
pub fn image_subsystem(path: &std::path::Path) -> Option<u16> {
    use std::io::Read;
    let mut head = vec![0u8; 4096];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut head).ok()?;
    head.truncate(n);
    pe_subsystem(&head)
}

/// Whether a process a sign-in command left behind keeps running when the
/// command ends: a window app (the browser it opened for the user, with
/// the user's other windows) does; the command's console helpers, and
/// anything that cannot be told, do not.
pub fn spared(subsystem: Option<u16>) -> bool {
    subsystem == Some(SUBSYSTEM_GUI)
}

/// Stand-in until `Win32_System_JobObjects` is enabled (see the module doc).
#[cfg(not(windows))]
pub struct Job;

#[cfg(not(windows))]
impl Job {
    pub fn new() -> Result<Job, String> {
        Err("job objects are Windows only".into())
    }
    pub fn for_child(_child: &std::process::Child) -> Result<Job, String> {
        Job::new()
    }
    pub fn assign(&self, _child: &std::process::Child) -> Result<(), String> {
        Err("job objects are Windows only".into())
    }
    pub fn terminate(&self) {}
    pub fn keep_on_close(&self) {}
    pub fn end_all_but_windows(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first bytes of a PE image with `subsystem`, its PE header at 0x80.
    fn image(subsystem: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x200];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x80 + 24 + 68..0x80 + 24 + 70].copy_from_slice(&subsystem.to_le_bytes());
        b
    }

    #[test]
    fn window_apps_are_spared_and_console_helpers_are_not() {
        assert_eq!(pe_subsystem(&image(SUBSYSTEM_GUI)), Some(SUBSYSTEM_GUI));
        assert_eq!(pe_subsystem(&image(SUBSYSTEM_CONSOLE)), Some(SUBSYSTEM_CONSOLE));
        assert!(spared(pe_subsystem(&image(SUBSYSTEM_GUI))));
        assert!(!spared(pe_subsystem(&image(SUBSYSTEM_CONSOLE))));
        // Not an image, cut short, or a header pointing outside: unknown,
        // so not spared.
        assert_eq!(pe_subsystem(b"#!/bin/sh"), None);
        assert_eq!(pe_subsystem(&image(SUBSYSTEM_GUI)[..0x90]), None);
        let mut far = image(SUBSYSTEM_GUI);
        far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_subsystem(&far), None);
        assert!(!spared(None));
    }

    #[cfg(windows)]
    #[test]
    fn real_programs_read_as_what_they_are() {
        let sys = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        assert_eq!(image_subsystem(&sys.join("cmd.exe")), Some(SUBSYSTEM_CONSOLE));
        assert_eq!(image_subsystem(&sys.join("wscript.exe")), Some(SUBSYSTEM_GUI));
    }
}
