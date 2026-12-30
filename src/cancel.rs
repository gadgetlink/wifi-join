//! Lets [`crate::leave`] cancel a [`crate::join`] on another thread.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::error::{Error, Result};

/// All calls of [`crate::join`] that are running in this process.
pub(crate) struct RunningJoins {
    state: Mutex<State>,
    /// Signals every cancellation and every end of a join.
    changed: Condvar,
}

struct State {
    next_id: u64,
    joins: Vec<Entry>,
}

struct Entry {
    id: u64,
    ssid: String,
    cancelled: bool,
}

impl State {
    fn is_cancelled(&self, id: u64) -> bool {
        self.joins
            .iter()
            .any(|entry| entry.id == id && entry.cancelled)
    }
}

impl RunningJoins {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                next_id: 0,
                joins: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }

    /// Registers a join. It counts as running until the result is dropped.
    pub fn start(&self, ssid: &str) -> RunningJoin<'_> {
        let mut state = self.lock();
        let id = state.next_id;
        state.next_id += 1;
        state.joins.push(Entry {
            id,
            ssid: ssid.to_owned(),
            cancelled: false,
        });
        RunningJoin { joins: self, id }
    }

    /// Cancels all running joins of a network and waits until they have
    /// cleaned up. Joins that start in the meantime are not affected.
    pub fn cancel(&self, ssid: &str) {
        let mut state = self.lock();
        for entry in state.joins.iter_mut().filter(|entry| entry.ssid == ssid) {
            entry.cancelled = true;
        }
        self.changed.notify_all();
        let _state = self
            .changed
            .wait_while(state, |state| {
                state
                    .joins
                    .iter()
                    .any(|entry| entry.ssid == ssid && entry.cancelled)
            })
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// Whether a join was cancelled and has not ended yet.
    #[cfg(test)]
    pub fn is_cancelling(&self) -> bool {
        self.lock().joins.iter().any(|entry| entry.cancelled)
    }

    /// Every change to the state is complete in itself, so it stays usable
    /// even if another thread panicked.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One running join, see [`RunningJoins::start`].
pub(crate) struct RunningJoin<'a> {
    joins: &'a RunningJoins,
    id: u64,
}

impl RunningJoin<'_> {
    pub fn is_cancelled(&self) -> bool {
        self.joins.lock().is_cancelled(self.id)
    }

    /// Fails with [`Error::Cancelled`] if the join was cancelled.
    pub fn check(&self) -> Result<()> {
        self.wait(Duration::ZERO)
    }

    /// Like `thread::sleep`, but fails with [`Error::Cancelled`] as soon as
    /// the join is cancelled.
    pub fn wait(&self, time: Duration) -> Result<()> {
        let (state, _) = self
            .joins
            .changed
            .wait_timeout_while(self.joins.lock(), time, |state| {
                !state.is_cancelled(self.id)
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.is_cancelled(self.id) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

impl Drop for RunningJoin<'_> {
    fn drop(&mut self) {
        self.joins.lock().joins.retain(|entry| entry.id != self.id);
        self.joins.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(30);

    #[test]
    fn cancel_interrupts_the_wait_and_returns_after_the_join_ended() {
        let joins = RunningJoins::new();
        let join = joins.start("Home");
        let start = Instant::now();
        std::thread::scope(|scope| {
            let ended = scope.spawn(move || {
                let result = join.wait(LONG);
                std::thread::sleep(Duration::from_millis(50)); // cleaning up
                let ended = Instant::now();
                drop(join);
                (result, ended)
            });
            joins.cancel("Home");
            let returned = Instant::now();
            let (result, ended) = ended.join().unwrap();
            assert!(matches!(result, Err(Error::Cancelled)));
            assert!(returned >= ended);
        });
        assert!(start.elapsed() < LONG);
    }

    #[test]
    fn cancel_affects_only_running_joins_of_the_same_network() {
        let joins = RunningJoins::new();
        joins.cancel("Home"); // nothing to wait for
        let home = joins.start("Home");
        joins.cancel("Cafe");
        assert!(home.wait(Duration::from_millis(1)).is_ok());
        assert!(!home.is_cancelled());
    }
}
