//! Background jobs of the tray app (a key check, the brain's CLI, an update
//! download): the work runs on a thread of its own, never on the UI thread,
//! and its completion is queued for the UI thread, which runs it with the
//! app state released.
//!
//! A completion is always queued, so the flag a job set ("a download is
//! under way", "the notes are being read") is always cleared: the work's
//! result, or Err when the work panicked or its thread could not start.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A queue another thread fills and the UI thread drains on a message.
pub type Queue<T> = Arc<Mutex<VecDeque<T>>>;

/// What a finished background job does on the UI thread.
pub type Job = Box<dyn FnOnce() + Send>;

/// The completion of a job: the work's value, or why there is none.
pub type Done<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// Starts a thread for a job's body (`std::thread::Builder` in the app).
pub type Starter = fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>;

/// The line a lost job's completion gets.
pub const JOB_LOST: &str = "The background work stopped unexpectedly; try again.";
pub const JOB_NOT_STARTED: &str = "Freefall could not start the background work; try again.";

pub fn queue<T>() -> Queue<T> {
    Arc::new(Mutex::new(VecDeque::new()))
}

pub fn drain<T>(q: &Queue<T>) -> Vec<T> {
    q.lock().map(|mut g| g.drain(..).collect()).unwrap_or_default()
}

/// Runs `work`, turning a panic into Err.
pub fn run_caught<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|_| JOB_LOST.to_string())
}

/// A thread named `freefall-job`.
pub fn thread_starter(body: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("freefall-job".into())
        .spawn(body)
        .map(drop)
}

/// Runs `work` on a thread from `start`, then queues `done` with its result
/// on `jobs` and calls `wake`. `done` is queued in every case: Err when the
/// work panicked or the thread did not start (then it is queued at once;
/// never run inline, since the caller usually holds the app state).
pub fn spawn<T: Send + 'static>(
    jobs: &Queue<Job>,
    wake: Arc<dyn Fn() + Send + Sync>,
    start: Starter,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(Result<T, String>) + Send + 'static,
) {
    let slot: Arc<Mutex<Option<Done<T>>>> = Arc::new(Mutex::new(Some(Box::new(done))));
    let (q, w, s) = (jobs.clone(), wake.clone(), slot.clone());
    let body = Box::new(move || {
        let r = run_caught(work);
        finish(&q, &*w, &s, r);
    });
    if start(body).is_err() {
        finish(jobs, &*wake, &slot, Err(JOB_NOT_STARTED.to_string()));
    }
}

fn finish<T: Send + 'static>(
    jobs: &Queue<Job>,
    wake: &(dyn Fn() + Send + Sync),
    slot: &Mutex<Option<Done<T>>>,
    r: Result<T, String>,
) {
    let done = match slot.lock() {
        Ok(mut g) => g.take(),
        Err(p) => p.into_inner().take(),
    };
    let Some(done) = done else { return };
    match jobs.lock() {
        Ok(mut g) => g.push_back(Box::new(move || done(r))),
        Err(p) => p.into_inner().push_back(Box::new(move || done(r))),
    }
    wake();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn run_all(q: &Queue<Job>) {
        for j in drain(q) {
            j();
        }
    }

    fn inline(body: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
        body();
        Ok(())
    }

    fn refused(_: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
        Err(std::io::Error::other("no threads"))
    }

    type Wake = Arc<dyn Fn() + Send + Sync>;
    type Fixture = (Queue<Job>, Arc<AtomicUsize>, Wake, Arc<Mutex<Vec<String>>>);

    fn fixture() -> Fixture {
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        (queue(), woken, wake, Arc::new(Mutex::new(Vec::new())))
    }

    #[test]
    fn every_job_queues_its_completion_even_when_lost() {
        let (q, woken, wake, seen) = fixture();
        let s = seen.clone();
        spawn(
            &q,
            wake.clone(),
            inline,
            || 7,
            move |r| s.lock().unwrap().push(format!("{r:?}")),
        );
        let s = seen.clone();
        spawn(
            &q,
            wake.clone(),
            inline,
            || -> u32 { panic!("boom") },
            move |r| s.lock().unwrap().push(format!("{r:?}")),
        );
        let s = seen.clone();
        spawn(
            &q,
            wake.clone(),
            refused,
            || 1,
            move |r| s.lock().unwrap().push(format!("{r:?}")),
        );
        assert!(seen.lock().unwrap().is_empty(), "completions run only from the queue");
        assert_eq!(woken.load(Ordering::SeqCst), 3);
        run_all(&q);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                "Ok(7)".to_string(),
                format!("Err({JOB_LOST:?})"),
                format!("Err({JOB_NOT_STARTED:?})")
            ]
        );
    }

    #[test]
    fn a_real_thread_reports_back() {
        let (q, _, wake, seen) = fixture();
        let s = seen.clone();
        spawn(
            &q,
            wake,
            thread_starter,
            || -> u8 { panic!("on the job thread") },
            move |r| s.lock().unwrap().push(format!("{}", r.is_err())),
        );
        let t = std::time::Instant::now();
        while q.lock().unwrap().is_empty() && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        run_all(&q);
        assert_eq!(*seen.lock().unwrap(), vec!["true".to_string()]);
    }
}
