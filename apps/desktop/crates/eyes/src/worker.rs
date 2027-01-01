//! Bounded worker pools for UIA and OCR: fails fast cleanly on saturation instead of spawning unbounded threads.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce() + Send + 'static>;

pub(crate) static UIA_POOL: Pool = Pool::new("lowfly-uia", 2);
pub(crate) static OCR_POOL: Pool = Pool::new("lowfly-ocr", 1);

struct Slot {
    tx: Sender<Job>,
    busy: Arc<AtomicBool>,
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
        let mut i = 0;
        while i < state.slots.len() {
            if !state.slots[i].busy.swap(true, Ordering::AcqRel) {
                match state.slots[i].tx.send(job) {
                    Ok(()) => return true,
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
        if alive.load(Ordering::Acquire) >= self.max_workers {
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
        state.slots.push(Slot { tx, busy });
        true
    }
}
