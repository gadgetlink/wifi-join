//! Runs the steps against `tests/fake-nmcli.sh`, never the real `nmcli`.
//! This shows that the calls are as intended, not that connecting works.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::cancel::RunningJoins;

const PASSWORD: &str = r"right \pass";
/// Longer than any test takes.
const LONG: Duration = Duration::from_secs(20);
const PASSWORD_LINE: &str = "802-11-wireless-security.psk:right\\ \\\\pass\n";

/// A fake `nmcli` with its own state directory, removed at the end.
struct Fake {
    dir: PathBuf,
    nmcli: Nmcli,
}

impl Fake {
    /// `networks` are `SIGNAL:SSID:SECURITY` lines. All accept [`PASSWORD`].
    fn new(networks: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "wifi-join-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("profiles")).unwrap();
        fs::create_dir(dir.join("secrets")).unwrap();
        let program = dir.join("nmcli");
        std::os::unix::fs::symlink(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-nmcli.sh"),
            &program,
        )
        .unwrap();
        let fake = Self {
            dir,
            nmcli: Nmcli {
                program,
                scan_wait: Duration::ZERO,
                monitor_start: Duration::ZERO,
                keyring_wait: Duration::ZERO,
                cancel_check: Duration::from_millis(5),
                // Not shared, because tests run in parallel.
                joins: Box::leak(Box::new(RunningJoins::new())),
            },
        };
        fake.write("networks", networks);
        fake.write("correct", PASSWORD_LINE);
        for file in ["active", "active-profiles", "args", "stdin", "events"] {
            fake.write(file, "");
        }
        fake
    }

    /// Adds a saved profile whose name differs from its SSID.
    fn save(&self, uuid: &str, ssid: &str, last_used: u64, password_line: &str) {
        let details = format!(
            "connection.id:Name of {uuid}\n802-11-wireless.ssid:{ssid}\n802-11-wireless.mode:infrastructure\n\
             802-11-wireless-security.key-mgmt:wpa-psk\nconnection.timestamp:{last_used}\n"
        );
        self.write(&format!("profiles/{uuid}"), &details);
        self.write(&format!("secrets/{uuid}"), password_line);
    }

    /// Adds a saved profile whose password is in the desktop's keyring.
    fn save_in_keyring(&self, uuid: &str, ssid: &str) {
        self.save(uuid, ssid, 1, "");
        let details = self.read(&format!("profiles/{uuid}"));
        self.write(
            &format!("profiles/{uuid}"),
            &format!("{details}802-11-wireless-security.psk-flags:1\n"),
        );
    }

    fn write(&self, file: &str, content: &str) {
        fs::write(self.dir.join(file), content).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.dir.join(file)).unwrap()
    }

    fn profiles(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir.join("profiles"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn was_called(&self, call: &str) -> bool {
        self.read("args").lines().any(|line| line == call)
    }

    /// Joins "Home" on another thread, calls `leave` once `nmcli` was called
    /// with `call`, and returns the result of joining.
    fn leave_during_join(&self, call: &str, leave: &str, password: Option<&str>) -> Result<()> {
        self.during_join(call, password, || self.nmcli.leave(leave))
    }

    /// Like [`Fake::leave_during_join`] with any `action`.
    fn during_join(
        &self,
        call: &str,
        password: Option<&str>,
        action: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        std::thread::scope(|scope| {
            let join = scope.spawn(|| self.nmcli.join("Home", password));
            let start = Instant::now();
            while !self.was_called(call) {
                assert!(start.elapsed() < LONG, "no {call}");
                std::thread::sleep(Duration::from_millis(5));
            }
            let start = Instant::now();
            action().unwrap();
            // Otherwise the join was not cancelled but ended by itself.
            assert!(start.elapsed() < LONG / 2);
            join.join().unwrap()
        })
    }

    /// Joins "Home" and cancels it exactly while `nmcli` works on `call`.
    fn cancel_at(&self, call: &str) -> Result<()> {
        let wait_until = |done: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !done() {
                assert!(start.elapsed() < LONG / 2, "{call}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        self.write("wait-at", call);
        std::thread::scope(|scope| {
            let join = scope.spawn(|| self.nmcli.join("Home", Some(PASSWORD)));
            wait_until(&|| self.read("args").contains(call));
            let leave = scope.spawn(|| self.nmcli.leave("Home"));
            wait_until(&|| self.nmcli.joins.is_cancelling());
            fs::remove_file(self.dir.join("wait-at")).unwrap();
            leave.join().unwrap().unwrap();
            join.join().unwrap()
        })
    }

    /// No argument of any call may contain the password, escaped or not.
    fn assert_no_password_in_args(&self, password: &str) {
        let args = self.read("args");
        assert!(!args.is_empty());
        assert!(!args.contains(password), "{args}");
        assert!(
            !args.contains(&password.replace('\\', r"\\").replace(' ', r"\ ")),
            "{args}"
        );
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn scan_merges_duplicates_and_marks_known_networks() {
    let fake = Fake::new("40:Home:WPA2\n90:Cafe:\n70:Home:WPA2\n");
    fake.save("u1", "Home", 5, "");
    let networks = fake.nmcli.scan().unwrap();
    let shown: Vec<_> = networks
        .iter()
        .map(|n| (n.ssid.as_str(), n.signal, n.known))
        .collect();
    assert_eq!(shown, [("Cafe", 90, false), ("Home", 70, true)]);
    assert!(fake.was_called("<device><wifi><rescan>"));
}

#[test]
fn active_network() {
    let fake = Fake::new("");
    assert_eq!(fake.nmcli.active().unwrap(), None);
    fake.write("active", "no:a\nyes:b\\:c\n");
    assert_eq!(fake.nmcli.active().unwrap().as_deref(), Some("b:c"));
}

#[test]
fn new_network_gets_a_profile_and_the_password_through_stdin() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
    assert_eq!(fake.profiles(), ["new-1"]);
    assert_eq!(fake.read("stdin"), PASSWORD_LINE);
    assert!(fake.was_called(
        "<connection><add><type><wifi><con-name><Home><ifname><*><ssid><Home>\
         <802-11-wireless-security.key-mgmt><wpa-psk><connection.autoconnect><no>"
    ));
    assert!(fake.was_called("<connection><up><uuid><new-1><passwd-file></dev/stdin>"));
    fake.assert_no_password_in_args(PASSWORD);
}

#[test]
fn ssids_with_special_characters() {
    for (ssid, listed) in [
        ("password", "password"),
        ("a:b", r"a\:b"),
        (r"Mü \ler", r"Mü \\ler"),
    ] {
        let fake = Fake::new(&format!("70:{listed}:WPA2\n"));
        fake.nmcli.join(ssid, Some(PASSWORD)).unwrap();
        let profile = fake.read("profiles/new-1");
        assert!(profile.contains(&format!("802-11-wireless.ssid:{ssid}\n")));
        fake.assert_no_password_in_args(PASSWORD);

        // The profile is found again and can be deleted.
        fake.nmcli.join(ssid, None).unwrap();
        fake.nmcli.forget(ssid).unwrap();
        assert!(fake.profiles().is_empty(), "{ssid}");
    }
}

#[test]
fn known_network_needs_no_password() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("old", "Home", 1, "wrong\n");
    fake.save("recent", "Home", 9, PASSWORD_LINE);
    fake.nmcli.join("Home", None).unwrap();
    assert!(fake.was_called("<connection><up><uuid><recent>"));
    assert_eq!(fake.profiles(), ["old", "recent"]);
}

#[test]
fn changed_password_reuses_the_profile() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("u1", "Home", 1, "802-11-wireless-security.psk:old-pass\n");
    fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
    assert_eq!(fake.profiles(), ["u1"]);
    assert_eq!(fake.read("secrets/u1"), PASSWORD_LINE);
    fake.assert_no_password_in_args(PASSWORD);
}

#[test]
fn wrong_password_deletes_only_the_new_profile() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("other", "Other", 1, "");
    let error = fake.nmcli.join("Home", Some("wrong-pass")).unwrap_err();
    assert!(matches!(error, Error::WrongPassword), "{error:?}");
    assert!(fake.was_called("<connection><down><uuid><new-1>"));
    assert_eq!(fake.profiles(), ["other"]);
    fake.assert_no_password_in_args("wrong-pass");
}

#[test]
fn wrong_password_keeps_a_known_profile() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("u1", "Home", 1, "802-11-wireless-security.psk:old-pass\n");
    let error = fake.nmcli.join("Home", Some("wrong-pass")).unwrap_err();
    assert!(matches!(error, Error::WrongPassword), "{error:?}");
    assert!(fake.was_called("<connection><down><uuid><u1>"));
    assert_eq!(fake.profiles(), ["u1"]);
}

#[test]
fn password_requests_of_another_connection_do_not_count() {
    // NetworkManager is connecting to another network on its own.
    let fake = Fake::new("70:Home:WPA2\n");
    let request = "wlan0: connecting (need authentication)\n";
    fake.write(
        "events",
        &format!("wlan0: using connection 'Phone'\n{request}"),
    );
    fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
}

#[test]
fn impossible_password_is_wrong_without_calling_nmcli() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.write("active", "yes:Home\n"); // not even needed
    let error = fake.nmcli.join("Home", Some("short")).unwrap_err();
    assert!(matches!(error, Error::WrongPassword), "{error:?}");
    assert_eq!(fake.read("args"), "");
}

#[test]
fn password_required_for_a_new_network() {
    let fake = Fake::new("70:Home:WPA2\n");
    let error = fake.nmcli.join("Home", None).unwrap_err();
    assert!(matches!(error, Error::PasswordRequired), "{error:?}");
    assert!(fake.profiles().is_empty());
}

#[test]
fn password_required_if_the_saved_one_no_longer_works() {
    let mut fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.keyring_wait = LONG;
    let start = Instant::now();
    fake.save("u1", "Home", 1, "802-11-wireless-security.psk:old-pass\n");
    let error = fake.nmcli.join("Home", None).unwrap_err();
    assert!(matches!(error, Error::PasswordRequired), "{error:?}");
    // The keyring has nothing to do with it, so there is no wait.
    assert!(start.elapsed() < LONG / 2);
    // Stops the attempt, so that the desktop closes its own dialog.
    assert!(fake.was_called("<connection><down><uuid><u1>"));
    assert_eq!(fake.profiles(), ["u1"]);
}

#[test]
fn password_in_the_keyring_is_used() {
    let mut fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.keyring_wait = LONG;
    fake.save_in_keyring("u1", "Home");
    fake.write("keyring", PASSWORD_LINE);
    fake.nmcli.join("Home", None).unwrap();
    assert!(!fake.read("args").contains("<connection><down>"));
}

#[test]
fn password_required_if_the_keyring_cannot_help() {
    let start = Instant::now();
    // Outdated, not there, no keyring. Only the second one needs the time limit.
    for (keyring, wait) in [
        (Some("802-11-wireless-security.psk:old-pass\n"), LONG),
        (Some(""), Duration::from_millis(100)),
        (None, LONG),
    ] {
        let mut fake = Fake::new("70:Home:WPA2\n");
        fake.nmcli.keyring_wait = wait;
        fake.save_in_keyring("u1", "Home");
        if let Some(line) = keyring {
            fake.write("keyring", line);
        }
        let error = fake.nmcli.join("Home", None).unwrap_err();
        assert!(
            matches!(error, Error::PasswordRequired),
            "{keyring:?} {error:?}"
        );
        // Closes the desktop's dialog.
        assert_eq!(
            fake.was_called("<connection><down><uuid><u1>"),
            keyring.is_some()
        );
        assert_eq!(fake.profiles(), ["u1"]);
    }
    assert!(start.elapsed() < LONG / 2);
}

#[test]
fn a_given_password_goes_before_the_keyring() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save_in_keyring("u1", "Home");
    fake.write("keyring", "802-11-wireless-security.psk:old-pass\n");
    fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
    assert_eq!(fake.read("stdin"), PASSWORD_LINE);
}

#[test]
fn missing_network_is_reported_after_a_new_scan() {
    let fake = Fake::new("70:Home:WPA2\n");
    let error = fake.nmcli.join("Away", Some(PASSWORD)).unwrap_err();
    assert!(matches!(error, Error::NetworkNotFound), "{error:?}");
    assert!(fake.was_called("<device><wifi><rescan>"));
    assert!(fake.profiles().is_empty());
}

#[test]
fn network_that_disappears_while_connecting() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.write("up-error", "The Wi-Fi network could not be found");
    let error = fake.nmcli.join("Home", Some(PASSWORD)).unwrap_err();
    assert!(matches!(error, Error::NetworkNotFound), "{error:?}");
    assert!(fake.profiles().is_empty());
}

#[test]
fn a_timeout_ends_the_attempt_of_a_known_network() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("u1", "Home", 1, PASSWORD_LINE);
    fake.write("up-timeout", "");
    let error = fake.nmcli.join("Home", None).unwrap_err();
    assert!(matches!(error, Error::Other(_)), "{error:?}");
    assert!(fake.was_called("<connection><down><uuid><u1>"));
    assert_eq!(fake.profiles(), ["u1"]);
}

#[test]
fn other_errors_keep_the_reason_and_clean_up() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.write("up-error", "IP configuration could not be reserved");
    let error = fake.nmcli.join("Home", Some(PASSWORD)).unwrap_err();
    assert!(matches!(error, Error::Other(_)), "{error:?}");
    assert!(error.to_string().contains("IP configuration"), "{error}");
    assert!(fake.profiles().is_empty());
}

#[test]
fn open_and_company_networks_are_refused() {
    let fake = Fake::new("70:Cafe:\n70:Work:WPA2 802.1X\n");
    for ssid in ["Cafe", "Work"] {
        let error = fake.nmcli.join(ssid, Some(PASSWORD)).unwrap_err();
        assert!(matches!(error, Error::Other(_)), "{error:?}");
    }
    assert!(fake.profiles().is_empty());
}

#[test]
fn already_connected_does_nothing() {
    let fake = Fake::new("70:Home:WPA2\n");
    // The second line is from another Wi-Fi card.
    for active in ["yes:Home\n", "yes:Other\nyes:Home\n"] {
        fake.write("active", active);
        fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
        assert!(!fake.read("args").contains("<connection>"), "{active}");
    }
}

#[test]
fn leave_disconnects_and_keeps_the_profile() {
    let fake = Fake::new("");
    fake.save("u1", "Home", 1, "");
    fake.save("u2", "Home", 2, "");
    fake.write("active-profiles", "e:802-3-ethernet\nu2:802-11-wireless\n");
    fake.nmcli.leave("Home").unwrap();
    assert!(fake.was_called("<connection><down><uuid><u2>"));
    assert!(!fake.was_called("<connection><down><uuid><u1>"));
    assert_eq!(fake.profiles(), ["u1", "u2"]);
}

#[test]
fn leave_does_not_touch_another_network() {
    let fake = Fake::new("");
    fake.save("u1", "Home", 1, "");
    fake.save("u2", "Other", 2, "");
    fake.nmcli.leave("Home").unwrap(); // not connected at all
    fake.write("active-profiles", "u2:802-11-wireless\n");
    fake.nmcli.leave("Home").unwrap();
    assert!(!fake.read("args").contains("<down>"));
}

#[test]
fn leave_works_for_open_networks_but_not_for_the_own_hotspot() {
    let fake = Fake::new("");
    let open = "connection.id:a\n802-11-wireless.ssid:Cafe\n";
    fake.write("profiles/open", open);
    fake.write("profiles/own", &format!("{open}802-11-wireless.mode:ap\n"));
    fake.write(
        "active-profiles",
        "own:802-11-wireless\nopen:802-11-wireless\n",
    );
    fake.nmcli.leave("Cafe").unwrap();
    assert!(fake.was_called("<connection><down><uuid><open>"));
    assert!(!fake.was_called("<connection><down><uuid><own>"));
}

#[test]
fn leave_reports_errors_only_if_still_connected() {
    let fake = Fake::new("");
    fake.save("u1", "Home", 1, "");
    fake.write("active-profiles", "u1:802-11-wireless\n");
    fake.write("down-error", "refused");
    let error = fake.nmcli.leave("Home").unwrap_err();
    assert!(matches!(error, Error::Other(_)), "{error:?}");
    fake.write("down-error", "already ended");
    fake.nmcli.leave("Home").unwrap();
}

#[test]
fn leave_cancels_a_join_that_is_searching() {
    let mut fake = Fake::new("");
    fake.nmcli.scan_wait = LONG;
    let result = fake.leave_during_join("<device><wifi><rescan>", "Home", Some(PASSWORD));
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(!fake.read("args").contains("<connection><add>"));
}

#[test]
fn leave_cancels_a_join_before_the_connection_starts() {
    let mut fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.monitor_start = LONG;
    let result = fake.leave_during_join("<device><monitor>", "Home", Some(PASSWORD));
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(!fake.read("args").contains("<connection><up>"));
    assert!(fake.profiles().is_empty());
}

#[test]
fn leave_cancels_a_join_that_is_connecting() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.write("up-hangs", "");
    let up = "<connection><up><uuid><new-1><passwd-file></dev/stdin>";
    let result = fake.leave_during_join(up, "Home", Some(PASSWORD));
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fake.was_called("<connection><down><uuid><new-1>"));
    assert!(fake.profiles().is_empty());

    // The next attempt is not affected.
    fs::remove_file(fake.dir.join("up-hangs")).unwrap();
    fs::remove_file(fake.dir.join("down")).unwrap();
    fake.nmcli.join("Home", Some(PASSWORD)).unwrap();
    assert_eq!(fake.profiles(), ["new-1"]);
}

#[test]
fn a_cancelled_join_keeps_a_known_profile() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("u1", "Home", 1, PASSWORD_LINE);
    fake.write("up-hangs", "");
    let result = fake.leave_during_join("<connection><up><uuid><u1>", "Home", None);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fake.was_called("<connection><down><uuid><u1>"));
    assert_eq!(fake.profiles(), ["u1"]);
}

#[test]
fn a_join_that_succeeds_while_being_cancelled_is_undone() {
    let mut fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.cancel_check = LONG; // notices it only when nmcli has ended
    let result = fake.cancel_at("<connection><up><uuid><new-1>");
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fake.was_called("<connection><down><uuid><new-1>"));
    assert!(fake.profiles().is_empty());
}

#[test]
fn a_join_that_fails_while_being_cancelled_reports_that_it_was_cancelled() {
    let fake = Fake::new("70:Home:WPA2\n");
    fake.write("add-error", "refused");
    let result = fake.cancel_at("<connection><add>");
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
}

#[test]
fn leaving_another_network_does_not_cancel_a_join() {
    let mut fake = Fake::new("70:Home:WPA2\n");
    fake.nmcli.monitor_start = Duration::from_millis(300);
    fake.leave_during_join("<device><monitor>", "Cafe", Some(PASSWORD))
        .unwrap();
    assert_eq!(fake.profiles(), ["new-1"]);
}

#[test]
fn forget_cancels_a_running_join() {
    let mut fake = Fake::new("");
    fake.nmcli.scan_wait = LONG;
    let result = fake.during_join("<device><wifi><rescan>", Some(PASSWORD), || {
        fake.nmcli.forget("Home")
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fake.profiles().is_empty());

    // A known network is gone as well.
    let fake = Fake::new("70:Home:WPA2\n");
    fake.save("u1", "Home", 1, PASSWORD_LINE);
    fake.write("up-hangs", "");
    let result = fake.during_join("<connection><up><uuid><u1>", None, || {
        fake.nmcli.forget("Home")
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fake.profiles().is_empty());
}

#[test]
fn forget_ignores_open_networks() {
    let fake = Fake::new("");
    fake.write(
        "profiles/open",
        "connection.id:a\n802-11-wireless.ssid:Cafe\n",
    );
    fake.nmcli.forget("Cafe").unwrap();
    assert_eq!(fake.profiles(), ["open"]);
}

#[test]
fn forget_deletes_all_profiles_of_the_ssid_only() {
    let fake = Fake::new("");
    fake.save("u1", "Home", 1, "");
    fake.save("u2", "Home", 2, "");
    fake.save("u3", "Other", 3, "");
    fake.nmcli.forget("Home").unwrap();
    assert_eq!(fake.profiles(), ["u3"]);
    fake.nmcli.forget("Unknown").unwrap();
    assert_eq!(fake.profiles(), ["u3"]);
}

#[test]
fn missing_nmcli_is_reported() {
    let mut fake = Fake::new("");
    fake.nmcli.program = fake.dir.join("does-not-exist");
    let error = fake.nmcli.join("Home", Some(PASSWORD)).unwrap_err();
    assert!(matches!(error, Error::BackendMissing(_)), "{error:?}");
}
