//! Replaceable worker threads: a hung UIA or OCR call is abandoned, never waited for.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

type Job = Box<dyn FnOnce() + Send + 'static>;

pub(crate) struct Pool {
    name: &'static str,
    slot: Mutex<Option<(Sender<Job>, Arc<AtomicBool>)>>,
}

impl Pool {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self { name, slot: Mutex::new(None) }
    }

    /// Runs the job on the pool thread. A thread still busy with an older job is abandoned
    /// (it exits by itself when that job returns) and a fresh one takes over.
    pub(crate) fn submit(&self, job: impl FnOnce() + Send + 'static) {
        let mut job: Job = Box::new(job);
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((tx, busy)) = slot.as_ref()
            && !busy.swap(true, Ordering::AcqRel)
        {
            match tx.send(job) {
                Ok(()) => return,
                Err(back) => job = back.0,
            }
        }
        let (tx, rx) = channel::<Job>();
        let busy = Arc::new(AtomicBool::new(true));
        let flag = busy.clone();
        let spawned = std::thread::Builder::new().name(self.name.into()).spawn(move || {
            crate::win::init_thread();
            while let Ok(job) = rx.recv() {
                let _ = catch_unwind(AssertUnwindSafe(job));
                flag.store(false, Ordering::Release);
            }
        });
        if spawned.is_ok() && tx.send(job).is_ok() {
            *slot = Some((tx, busy));
        } else {
            *slot = None;
        }
    }
}
