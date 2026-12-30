//! Runs the program `nmcli`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tracing::{debug, warn};

use crate::cancel::{RunningJoin, RunningJoins};
use crate::error::{Error, Result};
use crate::keyring::KeyringWait;
use crate::monitor::{PasswordRequests, Step};
use crate::parse::{Profile, display_args, password_file};

/// Exit code of `nmcli` when its time limit was reached.
const TIMEOUT_EXPIRED: i32 = 3;

/// Where `nmcli` is and how long to wait for it. Tests use a stand-in
/// program and shorter times.
pub(crate) struct Nmcli {
    pub program: PathBuf,
    /// Time NetworkManager gets to finish a scan.
    pub scan_wait: Duration,
    /// Time `nmcli device monitor` gets to start before connecting.
    pub monitor_start: Duration,
    /// Time the desktop's keyring gets to provide a password. Its password
    /// dialog can be open meanwhile.
    pub keyring_wait: Duration,
    /// How often [`Nmcli::activate`] looks whether it was cancelled.
    pub cancel_check: Duration,
    /// Shared by all calls in this process.
    pub joins: &'static RunningJoins,
}

/// A password for [`Nmcli::activate`]. Has no `Debug` on purpose.
pub(crate) struct Credentials<'a> {
    pub password: &'a str,
    /// At which request for a password this one counts as rejected.
    pub rejected_at: usize,
}

/// What the reader threads of [`Nmcli::activate`] report.
enum Event {
    /// `nmcli device monitor` reported this.
    Monitor(Step),
    /// `nmcli` was asked for a password but has none.
    PasswordMissing,
    /// `nmcli connection up` ended with this error output.
    Finished(String),
}

/// A child process that is stopped when this value goes out of scope, so
/// that no early return leaves one behind.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Both fail only if the process has already ended.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Nmcli {
    /// The installed `nmcli`.
    pub fn system() -> Self {
        static JOINS: RunningJoins = RunningJoins::new();
        Self {
            program: PathBuf::from("nmcli"),
            scan_wait: Duration::from_secs(3),
            monitor_start: Duration::from_millis(300),
            keyring_wait: Duration::from_secs(2),
            cancel_check: Duration::from_millis(50),
            joins: &JOINS,
        }
    }

    /// Prepares a call. `LC_ALL=C` makes `nmcli` answer in English
    /// regardless of the system language, which the parsing relies on.
    fn command(&self, args: &[&str]) -> Command {
        debug!("nmcli {}", display_args(args));
        let mut command = Command::new(&self.program);
        command.args(args).env("LC_ALL", "C").stdin(Stdio::null());
        command
    }

    /// Runs `nmcli` to its end and returns its standard output.
    pub fn run(&self, args: &[&str]) -> Result<String> {
        let output = self.command(args).output().map_err(Error::BackendMissing)?;
        if !output.status.success() {
            return Err(Error::Other(format!(
                "nmcli {} failed: {}",
                display_args(args),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        // SSIDs may contain invalid UTF-8, which becomes U+FFFD here.
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Connects with a saved profile and waits for the result.
    ///
    /// The password goes to `nmcli` through standard input, because
    /// arguments are visible to all users in the process list.
    ///
    /// `nmcli` has no message for a wrong password: NetworkManager asks for
    /// it again, `nmcli` gives the same answer, and so on until the time
    /// limit of 90 s. Therefore `nmcli device monitor` runs alongside and the
    /// requests are counted, see [`Credentials::rejected_at`].
    pub fn activate(
        &self,
        join: &RunningJoin,
        profile: &Profile,
        credentials: Option<Credentials>,
    ) -> Result<()> {
        let uuid = profile.uuid.as_str();
        let (sender, events) = mpsc::channel();

        let mut monitor = self
            .command(&["device", "monitor"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map(Running)
            .map_err(Error::BackendMissing)?;
        if let Some(output) = monitor.0.stdout.take() {
            let sender = sender.clone();
            let requests = PasswordRequests::new(&profile.name);
            std::thread::spawn(move || report_steps(output, requests, &sender));
        }
        // A late start only delays the detection by one request.
        join.wait(self.monitor_start)?;

        let mut args = vec!["connection", "up", "uuid", uuid];
        if credentials.is_some() {
            args.extend(["passwd-file", "/dev/stdin"]);
        }
        let mut command = self.command(&args);
        if credentials.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut up = command
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map(Running)
            .map_err(Error::BackendMissing)?;
        if let Some(errors) = up.0.stderr.take() {
            std::thread::spawn(move || report_errors(errors, &sender));
        }
        // Taking stdin closes it afterwards, which `nmcli` waits for.
        if let (Some(mut stdin), Some(credentials)) = (up.0.stdin.take(), &credentials)
            && let Err(error) = stdin.write_all(password_file(credentials.password).as_bytes())
        {
            // `nmcli` ended early and reports the reason itself.
            debug!("nmcli did not read the password: {error}");
        }

        let mut keyring = (credentials.is_none() && profile.in_keyring)
            .then(|| KeyringWait::new(self.keyring_wait));
        loop {
            let event = events.recv_timeout(self.cancel_check);
            // Also if it has just succeeded.
            if join.is_cancelled() {
                self.stop_connecting(uuid);
                return Err(Error::Cancelled);
            }
            if let Some(keyring) = &mut keyring {
                let now = Instant::now();
                let hopeless = match &event {
                    Ok(Event::Monitor(step)) => keyring.step(*step, now),
                    Ok(Event::PasswordMissing) => {
                        keyring.password_missing(now);
                        Ok(())
                    }
                    // The result counts, even if it arrives late.
                    Ok(Event::Finished(_)) => Ok(()),
                    Err(_) => keyring.check(now),
                };
                if let Err(error) = hopeless {
                    self.stop_connecting(uuid);
                    return Err(error);
                }
            }
            let event = match event {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Other("nmcli ended without a result".to_owned()));
                }
            };
            match (event, &credentials) {
                (Event::Monitor(Step::Requested(count)), Some(credentials))
                    if count >= credentials.rejected_at =>
                {
                    self.stop_connecting(uuid);
                    return Err(Error::WrongPassword);
                }
                (Event::PasswordMissing, None) if keyring.is_none() => {
                    // Otherwise NetworkManager would go on to ask the desktop,
                    // which opens its own password dialog.
                    self.stop_connecting(uuid);
                    return Err(Error::PasswordRequired);
                }
                (Event::Finished(errors), credentials) => {
                    let status =
                        up.0.wait()
                            .map_err(|error| Error::Other(format!("nmcli was lost: {error}")))?;
                    if status.success() {
                        return Ok(());
                    }
                    if status.code() == Some(TIMEOUT_EXPIRED) {
                        // Only `nmcli` gave up, NetworkManager did not.
                        self.stop_connecting(uuid);
                    }
                    let secret = credentials.as_ref().map(|c| c.password);
                    return Err(connection_error(&errors, secret));
                }
                (Event::Monitor(_) | Event::PasswordMissing, _) => {}
            }
        }
    }

    /// Ends a connection attempt that would otherwise go on in
    /// NetworkManager. A failure here must not hide the original error.
    fn stop_connecting(&self, uuid: &str) {
        if let Err(error) = self.run(&["connection", "down", "uuid", uuid]) {
            warn!("could not stop connecting: {error}");
        }
    }
}

/// Reports the steps in the output of `nmcli device monitor`.
fn report_steps(output: impl Read, mut requests: PasswordRequests, sender: &Sender<Event>) {
    for line in BufReader::new(output).lines().map_while(|line| line.ok()) {
        if let Some(step) = requests.read(&line, Instant::now())
            && sender.send(Event::Monitor(step)).is_err()
        {
            return; // nobody is listening any more
        }
    }
}

/// Collects the error output of `nmcli connection up` until it ends.
fn report_errors(errors: impl Read, sender: &Sender<Event>) {
    let mut text = String::new();
    for line in BufReader::new(errors).lines().map_while(|line| line.ok()) {
        if line.contains("not given in 'passwd-file'") {
            // Fails only if nobody is listening any more.
            let _ = sender.send(Event::PasswordMissing);
        }
        text.push_str(&line);
        text.push('\n');
    }
    let _ = sender.send(Event::Finished(text));
}

/// Translates the error output of `nmcli connection up`.
fn connection_error(errors: &str, password: Option<&str>) -> Error {
    if errors.contains("The Wi-Fi network could not be found") {
        return Error::NetworkNotFound;
    }
    // Neither `nmcli` nor a keyring had one.
    if password.is_none() && errors.contains("Secrets were required, but not provided") {
        return Error::PasswordRequired;
    }
    let mut text = errors
        .lines()
        .find_map(|line| line.strip_prefix("Error: "))
        .unwrap_or(errors)
        .trim()
        .to_owned();
    // `nmcli` does not print the password. This makes sure of it.
    if let Some(password) = password {
        text = text.replace(password, "***");
    }
    Error::Other(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_errors_are_translated() {
        let missing = "Error: Connection activation failed: The Wi-Fi network could not be found\n";
        assert!(matches!(
            connection_error(missing, None),
            Error::NetworkNotFound
        ));
        let secrets =
            "Error: Connection activation failed: Secrets were required, but not provided\n";
        assert!(matches!(
            connection_error(secrets, None),
            Error::PasswordRequired
        ));
        assert!(matches!(
            connection_error(secrets, Some("secret-1")),
            Error::Other(_)
        ));
        let other = "noise\nError: Timeout expired (90 seconds)\nHint: use 'journalctl'\n";
        assert_eq!(
            connection_error(other, None).to_string(),
            "Timeout expired (90 seconds)"
        );
    }

    #[test]
    fn connection_errors_never_contain_the_password() {
        let error = connection_error("Error: bad 'secret-1'\n", Some("secret-1"));
        assert_eq!(error.to_string(), "bad '***'");
        assert!(!format!("{error:?}").contains("secret-1"));
    }
}
