//! Bounded worker pools for UIA and OCR: fails fast cleanly on saturation instead of spawning unbounded threads.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send + 'static>;

pub(crate) static UIA_POOL: Pool = Pool::new("lowfly-uia", 2);
/// The scan at every start of speech. A window with 10,000 elements keeps it busy for 5 s, which an action cannot wait for.
pub(crate) static SCAN_POOL: Pool = Pool::new("lowfly-uia-scan", 1);
pub(crate) static OCR_POOL: Pool = Pool::new("lowfly-ocr", 1);

/// A program that hangs in the middle of a scan holds its worker until it is closed, whatever time limit was set.
/// After this long another worker takes over.
const STUCK: Duration = Duration::from_secs(10);

struct Slot {
    tx: Sender<Job>,
    busy: Arc<AtomicBool>,
    since: Instant,
}

struct State {
    slots: Vec<Slot>,
    alive: Option<Arc<AtomicUsize>>,
}

struct ExitGuard(Arc<AtomicUsize>);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct Pool {
    name: &'static str,
    max_workers: usize,
    state: Mutex<State>,
}

impl Pool {
    pub(crate) const fn new(name: &'static str, max_workers: usize) -> Self {
        Self { name, max_workers, state: Mutex::new(State { slots: Vec::new(), alive: None }) }
    }

    /// Runs `job` on a bounded worker pool. Returns `false` immediately when all worker slots are busy or spawning fails.
    pub(crate) fn submit(&self, job: impl FnOnce() + Send + 'static) -> bool {
        let mut job: Job = Box::new(job);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.slots.retain(|slot| !slot.busy.load(Ordering::Acquire) || slot.since.elapsed() < STUCK);
        let mut i = 0;
        while i < state.slots.len() {
            if !state.slots[i].busy.swap(true, Ordering::AcqRel) {
                match state.slots[i].tx.send(job) {
                    Ok(()) => {
                        state.slots[i].since = Instant::now();
                        return true;
                    }
                    Err(back) => {
                        job = back.0;
                        state.slots.swap_remove(i);
                        continue;
                    }
                }
            }
            i += 1;
        }
        let alive = state.alive.get_or_insert_with(|| Arc::new(AtomicUsize::new(0))).clone();
        if state.slots.len() >= self.max_workers || alive.load(Ordering::Acquire) >= self.max_workers * 4 {
            return false;
        }
        alive.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = channel::<Job>();
        let busy = Arc::new(AtomicBool::new(true));
        let flag = busy.clone();
        let counter = alive.clone();
        let spawned = std::thread::Builder::new().name(self.name.into()).spawn(move || {
            let _exit = ExitGuard(counter);
            let _com = crate::win::ComGuard::init_mta();
            while let Ok(job) = rx.recv() {
                let _ = catch_unwind(AssertUnwindSafe(job));
                flag.store(false, Ordering::Release);
            }
            // Drop thread-local COM/WinRT objects while COM is still initialized on this worker.
            crate::uia::clear_thread();
            crate::ocr::clear_thread();
        });
        if spawned.is_err() {
            alive.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        if tx.send(job).is_err() {
            return false;
        }
        state.slots.push(Slot { tx, busy, since: Instant::now() });
        true
    }

    /// Runs a job that acts on the screen and waits for its answer. The job asks whether it may right before it acts:
    /// no longer once the caller stopped waiting. `Err(false)` means that it did not act and never will.
    pub(crate) fn act<T: Send + 'static>(
        &self,
        timeout: Duration,
        job: impl FnOnce(&dyn Fn() -> bool) -> T + Send + 'static,
    ) -> Result<T, bool> {
        let taken = Arc::new(AtomicBool::new(false));
        let worker = taken.clone();
        let (tx, rx) = channel();
        if !self.submit(move || {
            let _ = tx.send(job(&|| !worker.swap(true, Ordering::AcqRel)));
        }) {
            return Err(false);
        }
        rx.recv_timeout(timeout).map_err(|_| taken.swap(true, Ordering::AcqRel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_that_does_not_come_back_is_replaced() {
        let pool = Pool::new("test", 1);
        let (release, hung) = channel::<()>();
        assert!(pool.submit(move || {
            let _ = hung.recv();
        }));
        assert!(!pool.submit(|| ()), "busy, not stuck");
        pool.state.lock().unwrap().slots[0].since -= STUCK;
        let (tx, rx) = channel();
        assert!(pool.submit(move || tx.send(()).unwrap()));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(release);
    }

    #[test]
    fn a_job_acts_only_while_the_caller_waits() {
        let pool = Pool::new("test", 2);
        let (hold, held) = channel::<()>();
        let (tx, acted) = channel();
        let late = pool.act(Duration::from_millis(20), move |may| {
            let _ = held.recv();
            tx.send(may()).unwrap();
        });
        assert_eq!(late, Err(false));
        drop(hold);
        assert_eq!(acted.recv(), Ok(false));

        let (hold, held) = channel::<()>();
        let begun = pool.act(Duration::from_millis(500), move |may| may() && held.recv().is_ok());
        assert_eq!(begun, Err(true));
        drop(hold);
    }

    #[test]
    fn a_timed_out_invoke_cannot_race_the_fallback_click() {
        let pool = Pool::new("test", 1);
        let (hold, held) = channel::<()>();
        let invoke_count = Arc::new(AtomicUsize::new(0));
        let worker_count = invoke_count.clone();
        let (done_tx, done_rx) = channel();
        let result = pool.act(Duration::from_millis(20), move |may| {
            let _ = held.recv();
            let invoked = may();
            if invoked {
                worker_count.fetch_add(1, Ordering::Relaxed);
            }
            let _ = done_tx.send(invoked);
        });
        let fallback_count = AtomicUsize::new(0);
        if matches!(result, Err(false)) {
            fallback_count.fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(fallback_count.load(Ordering::Relaxed), 1, "the caller may fall back only if invoke was not taken");
        drop(hold);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(1)), Ok(false));
        assert_eq!(invoke_count.load(Ordering::Relaxed), 0);
    }
}
