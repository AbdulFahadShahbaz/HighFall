//! Job objects (F03): the brain and every brain command run in a job with
//! KILL_ON_JOB_CLOSE, so they die with the app even after a crash, and a
//! cancelled command takes its children with it.
//!
//! TODO(P0): the `windows` feature `Win32_System_JobObjects` is not enabled
//! for freefall-app yet. The real implementation below is written against
//! windows 0.62.2 and compiled out with `cfg(any())`; once the feature is
//! added to windows-app/Cargo.toml, change both `cfg(any())` to
//! `cfg(all())` and delete the stand-in. Until then [`Job::new`] fails and
//! callers go on without a job: `FREEFALL_EXIT_WITH_APP` (stdin closes when
//! the app exits, even on a crash) still stops the brain.

#[cfg(windows)]
mod real {
    use std::process::Child;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject,
    };
    use windows::core::PCWSTR;

    /// A job whose processes all end when it is closed (dropped).
    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}

    impl Job {
        pub fn new() -> Result<Job, String> {
            // SAFETY: plain Win32 calls on a handle this function owns.
            unsafe {
                let h = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| format!("job: {e}"))?;
                let job = Job(h);
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
                .map_err(|e| format!("job: {e}"))?;
                Ok(job)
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

/// Stand-in until `Win32_System_JobObjects` is enabled (see the module doc).
#[cfg(not(windows))]
pub struct Job;

#[cfg(not(windows))]
impl Job {
    pub fn new() -> Result<Job, String> {
        Err("job objects are not built in (windows feature Win32_System_JobObjects)".into())
    }
    pub fn for_child(_child: &std::process::Child) -> Result<Job, String> {
        Job::new()
    }
    pub fn assign(&self, _child: &std::process::Child) -> Result<(), String> {
        Err("job objects are not built in".into())
    }
    pub fn terminate(&self) {}
}
