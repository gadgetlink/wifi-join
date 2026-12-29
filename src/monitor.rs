//! Follows the output of `nmcli device monitor`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// NetworkManager gives up connecting to an access point after 25 s without a
/// result and then asks for the password again, right or wrong. That is how a
/// network looks that disappeared meanwhile. A rejected password took at most
/// 16 s in all measurements. 2 s are left for inaccurate timers.
const NO_ANSWER: Duration = Duration::from_secs(23);

/// Counts how often NetworkManager asks for the password of one connection.
pub(crate) struct PasswordRequests {
    /// Name of the profile, as printed by `nmcli`.
    connection: String,
    devices: HashMap<String, Device>,
}

#[derive(Default)]
struct Device {
    /// Whether it is busy with a different connection.
    other_connection: bool,
    requests: usize,
    /// When it began to connect to the access point.
    configuring_since: Option<Instant>,
}

impl PasswordRequests {
    pub fn new(connection: &str) -> Self {
        Self {
            connection: connection.to_owned(),
            devices: HashMap::new(),
        }
    }

    /// Reads one line like `wlan0: connecting (need authentication)`. If it
    /// is a request for the password, returns how many there were so far.
    /// `now` is the time at which the line was printed.
    pub fn read(&mut self, line: &str, now: Instant) -> Option<usize> {
        let (name, event) = line.split_once(": ")?;
        let device = self.devices.entry(name.to_owned()).or_default();
        if let Some(connection) = event.strip_prefix("using connection '") {
            *device = Device {
                other_connection: connection.strip_suffix('\'') != Some(&self.connection),
                ..Device::default()
            };
        }
        if event == "connecting (configuring)" {
            device.configuring_since = Some(now);
        }
        if event != "connecting (need authentication)" || device.other_connection {
            return None;
        }
        let no_answer = device
            .configuring_since
            .take()
            .is_some_and(|since| now.duration_since(since) >= NO_ANSWER);
        if no_answer {
            return None;
        }
        device.requests += 1;
        Some(device.requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &str = "wlan0: connecting (need authentication)";

    #[test]
    fn requests_are_counted_per_device() {
        let now = Instant::now();
        let mut requests = PasswordRequests::new("Home");
        assert_eq!(requests.read("wlan0: using connection 'Home'", now), None);
        assert_eq!(requests.read(REQUEST, now), Some(1));
        assert_eq!(requests.read("wlan0: connecting (prepare)", now), None);
        assert_eq!(
            requests.read("wlan1: connecting (need authentication)", now),
            Some(1)
        );
        assert_eq!(requests.read(REQUEST, now), Some(2));
        assert_eq!(requests.read("garbage", now), None);
    }

    #[test]
    fn other_connections_are_ignored() {
        let now = Instant::now();
        let mut requests = PasswordRequests::new("it's: Home");
        // The monitor started too late to see which connection this is.
        assert_eq!(requests.read(REQUEST, now), Some(1));
        assert_eq!(requests.read("wlan0: using connection 'Phone'", now), None);
        assert_eq!(requests.read(REQUEST, now), None);
        assert_eq!(
            requests.read("wlan0: using connection 'it's: Home'", now),
            None
        );
        assert_eq!(requests.read(REQUEST, now), Some(1));
    }

    #[test]
    fn a_request_after_a_timeout_is_no_rejection() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut requests = PasswordRequests::new("Home");
        assert_eq!(requests.read(REQUEST, start), Some(1));
        requests.read("wlan0: connecting (configuring)", start);
        assert_eq!(requests.read(REQUEST, after(25)), None);
        // The next attempt is measured on its own.
        requests.read("wlan0: connecting (configuring)", after(25));
        assert_eq!(requests.read(REQUEST, after(41)), Some(2));
    }
}
