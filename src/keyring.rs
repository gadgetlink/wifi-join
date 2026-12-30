//! Decides how long the desktop's keyring may take to provide a password.

use std::time::{Duration, Instant};

use crate::error::Error;
use crate::monitor::Step;

/// Follows a connection attempt whose password is in the desktop's keyring.
///
/// NetworkManager asks `nmcli` first, which has no password, and then the
/// keyring. If the keyring has none either, the desktop opens a password
/// dialog and nothing more happens. An outdated one leads to a second request.
pub(crate) struct KeyringWait {
    limit: Duration,
    requested: bool,
    answered: bool,
    deadline: Option<Instant>,
}

impl KeyringWait {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            requested: false,
            answered: false,
            deadline: None,
        }
    }

    /// Takes in what the monitor reported. Fails if the attempt is hopeless.
    pub fn step(&mut self, step: Step, now: Instant) -> Result<(), Error> {
        match step {
            Step::Requested(_) if self.answered => return Err(Error::PasswordRequired),
            Step::Requested(_) => {
                self.requested = true;
                self.deadline = Some(now + self.limit);
            }
            Step::NoAnswer => return Err(Error::NetworkNotFound),
            Step::Continued => {
                self.answered = self.requested;
                self.deadline = None;
            }
        }
        Ok(())
    }

    /// `nmcli` reported that it has no password. This only matters if the
    /// monitor started too late to see the request. It must not do more,
    /// because the two reports can arrive in any order.
    pub fn password_missing(&mut self, now: Instant) {
        if !self.requested {
            self.deadline = Some(now + self.limit);
        }
    }

    /// Fails if the keyring had enough time to answer.
    pub fn check(&self, now: Instant) -> Result<(), Error> {
        match self.deadline {
            Some(deadline) if now >= deadline => Err(Error::PasswordRequired),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(2);

    #[test]
    fn an_answer_in_time_ends_the_wait() {
        let start = Instant::now();
        let mut wait = KeyringWait::new(LIMIT);
        wait.step(Step::Continued, start).unwrap(); // before the request
        assert!(wait.check(start + 2 * LIMIT).is_ok());
        wait.step(Step::Requested(1), start).unwrap();
        assert!(wait.check(start + LIMIT / 2).is_ok());
        wait.step(Step::Continued, start).unwrap();
        wait.password_missing(start); // arrives late
        assert!(wait.check(start + 2 * LIMIT).is_ok());
    }

    #[test]
    fn no_answer_means_that_there_is_no_password() {
        let start = Instant::now();
        let mut wait = KeyringWait::new(LIMIT);
        wait.step(Step::Requested(1), start).unwrap();
        let error = wait.check(start + LIMIT).unwrap_err();
        assert!(matches!(error, Error::PasswordRequired), "{error:?}");
    }

    #[test]
    fn the_wait_is_limited_even_if_the_monitor_missed_the_request() {
        let start = Instant::now();
        let mut wait = KeyringWait::new(LIMIT);
        wait.password_missing(start);
        assert!(wait.check(start + LIMIT).is_err());
        wait.step(Step::Continued, start).unwrap();
        assert!(wait.check(start + LIMIT).is_ok());
        // Still counts as the first request.
        wait.step(Step::Requested(1), start).unwrap();
    }

    #[test]
    fn a_second_request_means_that_the_password_is_outdated() {
        let start = Instant::now();
        let mut wait = KeyringWait::new(LIMIT);
        wait.step(Step::Requested(1), start).unwrap();
        wait.step(Step::Continued, start).unwrap();
        let error = wait.step(Step::Requested(2), start).unwrap_err();
        assert!(matches!(error, Error::PasswordRequired), "{error:?}");
    }

    #[test]
    fn a_network_that_does_not_answer_is_not_found() {
        let start = Instant::now();
        let mut wait = KeyringWait::new(LIMIT);
        wait.step(Step::Requested(1), start).unwrap();
        wait.step(Step::Continued, start).unwrap();
        let error = wait.step(Step::NoAnswer, start).unwrap_err();
        assert!(matches!(error, Error::NetworkNotFound), "{error:?}");
    }
}
