//! The threads that this crate starts and that borrow nothing: who ends a run can wait
//! until they are gone.

use std::io;
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Threads that end by themselves once the reads of their run are cancelled.
#[derive(Default)]
pub(crate) struct Threads(Mutex<Vec<JoinHandle<()>>>);

impl Threads {
    /// Starts one.
    ///
    /// # Errors
    ///
    /// The system gives none.
    pub(crate) fn spawn(&self, name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let thread = thread::Builder::new().name(name.into()).spawn(work)?;
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(thread);
        Ok(())
    }

    /// Waits until all are gone, up to `until`: a thread has no join that gives up, so
    /// that they are asked every millisecond. Those that are left end later.
    pub(crate) fn join(&self, until: Instant) {
        let mut all = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        loop {
            // What ended is gone from the system once it is joined, and not before.
            for ended in all.extract_if(.., |thread| thread.is_finished()) {
                // Its panic was told where it was caught.
                let _ = ended.join();
            }
            if all.is_empty() || Instant::now() >= until {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn those_that_hang_are_left_behind() {
        let threads = Threads::default();
        let (end, ended) = mpsc::channel::<()>();
        threads.spawn("ends", || ()).unwrap();
        threads
            .spawn("hangs", move || {
                let _ = ended.recv();
            })
            .unwrap();
        let start = Instant::now();
        threads.join(start + Duration::from_millis(20));
        assert!(start.elapsed() >= Duration::from_millis(20));
        // Nothing is left to wait for, whatever it does.
        threads.join(start + Duration::from_secs(1000));
        drop(end);
    }
}
