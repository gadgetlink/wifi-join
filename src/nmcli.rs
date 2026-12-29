//! Runs the program `nmcli`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use tracing::{debug, warn};

use crate::error::{Error, Result};
use crate::parse::{display_args, password_file};

/// Where `nmcli` is and how long to wait for it. Tests use a stand-in
/// program and shorter times.
pub(crate) struct Nmcli {
    pub program: PathBuf,
    /// Time NetworkManager gets to finish a scan.
    pub scan_wait: Duration,
    /// Time `nmcli device monitor` gets to start before connecting.
    pub monitor_start: Duration,
}

/// A password for [`Nmcli::activate`]. Has no `Debug` on purpose.
pub(crate) struct Credentials<'a> {
    pub password: &'a str,
    /// At which request for a password this one counts as rejected.
    pub rejected_at: usize,
}

/// What the reader threads of [`Nmcli::activate`] report.
enum Event {
    /// NetworkManager asked for a password for the n-th time.
    PasswordRequest(usize),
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
        Self {
            program: PathBuf::from("nmcli"),
            scan_wait: Duration::from_secs(3),
            monitor_start: Duration::from_millis(300),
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
    pub fn activate(&self, uuid: &str, credentials: Option<Credentials>) -> Result<()> {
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
            std::thread::spawn(move || report_password_requests(output, &sender));
        }
        // A late start only delays the detection by one request.
        std::thread::sleep(self.monitor_start);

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

        for event in events {
            match (event, &credentials) {
                (Event::PasswordRequest(count), Some(credentials))
                    if count >= credentials.rejected_at =>
                {
                    self.stop_connecting(uuid);
                    return Err(Error::WrongPassword);
                }
                (Event::PasswordMissing, None) => {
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
                    let secret = credentials.as_ref().map(|c| c.password);
                    return Err(connection_error(&errors, secret));
                }
                (Event::PasswordRequest(_) | Event::PasswordMissing, _) => {}
            }
        }
        Err(Error::Other("nmcli ended without a result".to_owned()))
    }

    /// Ends a connection attempt that would otherwise go on in
    /// NetworkManager. A failure here must not hide the original error.
    fn stop_connecting(&self, uuid: &str) {
        if let Err(error) = self.run(&["connection", "down", "uuid", uuid]) {
            warn!("could not stop connecting: {error}");
        }
    }
}

/// Counts lines like `wlan0: connecting (need authentication)` of
/// `nmcli device monitor`, separately for each device.
fn report_password_requests(output: impl Read, sender: &Sender<Event>) {
    let mut requests: HashMap<String, usize> = HashMap::new();
    for line in BufReader::new(output).lines().map_while(|line| line.ok()) {
        if let Some(device) = line.strip_suffix(": connecting (need authentication)") {
            let count = requests.entry(device.to_owned()).or_default();
            *count += 1;
            if sender.send(Event::PasswordRequest(*count)).is_err() {
                return; // nobody is listening any more
            }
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

    #[test]
    fn requests_are_counted_per_device() {
        let output = "wlan0: connecting (need authentication)\n\
                      wlan0: connecting (prepare)\n\
                      wlan1: connecting (need authentication)\n\
                      wlan0: connecting (need authentication)\n";
        let (sender, events) = mpsc::channel();
        report_password_requests(output.as_bytes(), &sender);
        drop(sender);
        let counts: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                Event::PasswordRequest(count) => Some(count),
                Event::PasswordMissing | Event::Finished(_) => None,
            })
            .collect();
        assert_eq!(counts, [1, 1, 2]);
    }
}
