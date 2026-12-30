//! Pure functions: reading `nmcli` output and preparing its input.

use std::cmp::Reverse;
use std::collections::HashSet;

/// One access point of `nmcli -t -f SIGNAL,SSID,SECURITY device wifi list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccessPoint {
    pub signal: u8,
    pub ssid: String,
    /// e.g. `WPA2`, `WPA2 WPA3`, `WPA2 802.1X`, or empty for open networks.
    pub security: String,
}

impl AccessPoint {
    /// Whether it accepts a shared password (WPA-Personal).
    pub fn is_personal(&self) -> bool {
        self.security.contains("WPA") && !self.security.contains("802.1X")
    }
}

/// The fields of a saved profile that matter here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Profile {
    pub uuid: String,
    /// Shown in lists. Can be changed freely, often equal to the SSID.
    pub name: String,
    pub ssid: String,
    /// When it was last connected (Unix time), 0 if never.
    pub last_used: u64,
    /// Whether it uses a shared password (WPA-Personal). Profiles of company
    /// and open networks are not ours to use or delete.
    pub personal: bool,
    /// Whether the password is stored by the desktop, for this user only,
    /// instead of by NetworkManager.
    pub in_keyring: bool,
}

/// Splits one line of `nmcli -t` ("terse") table output into its fields.
///
/// Fields are separated by `:`. Inside a field, `nmcli` writes `:` as `\:`
/// and `\` as `\\`, so a plain `split(':')` would cut such SSIDs apart.
///
/// Example: `70:EXAM\:PLE` → `["70", "EXAM:PLE"]`.
pub(crate) fn split_terse(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => field.extend(chars.next()),
            ':' => fields.push(std::mem::take(&mut field)),
            c => field.push(c),
        }
    }
    fields.push(field);
    fields
}

/// Reads `SIGNAL:SSID:SECURITY` lines. Skips lines that cannot be parsed and
/// hidden networks (empty SSID).
pub(crate) fn access_points(output: &str) -> Vec<AccessPoint> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = split_terse(line).into_iter();
            let signal = fields.next()?.parse().ok()?;
            let ssid = fields.next().filter(|ssid| !ssid.is_empty())?;
            let security = fields.next().unwrap_or_default();
            Some(AccessPoint {
                signal,
                ssid,
                security,
            })
        })
        .collect()
}

/// Keeps the strongest access point of each SSID, strongest first.
pub(crate) fn strongest_per_ssid(mut points: Vec<AccessPoint>) -> Vec<AccessPoint> {
    points.sort_by_key(|point| Reverse(point.signal));
    let mut seen = HashSet::new();
    // The set needs its own copy: `points` is being modified meanwhile.
    points.retain(|point| seen.insert(point.ssid.clone()));
    points
}

/// Reads `ACTIVE:SSID` lines and returns the SSIDs of the active ones, one for
/// each connected Wi-Fi card.
pub(crate) fn active_ssids(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = split_terse(line).into_iter();
            (fields.next()? == "yes").then(|| fields.next())?
        })
        .collect()
}

/// Reads `UUID:TYPE` lines and returns the UUIDs of Wi-Fi profiles.
pub(crate) fn wifi_uuids(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.strip_suffix(":802-11-wireless"))
        .map(str::to_owned)
        .collect()
}

/// Reads the details of one Wi-Fi profile, one `field:value` per line. Unlike
/// in tables, `nmcli` does not escape the value here.
///
/// Returns `None` unless it is a profile for joining a network: the
/// computer's own hotspot is not ours to touch.
pub(crate) fn profile(uuid: &str, output: &str) -> Option<Profile> {
    let value = |field: &str| {
        output
            .lines()
            .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
    };
    if !matches!(
        value("802-11-wireless.mode"),
        None | Some("" | "infrastructure")
    ) {
        return None;
    }
    Some(Profile {
        uuid: uuid.to_owned(),
        name: value("connection.id")?.to_owned(),
        ssid: value("802-11-wireless.ssid")?.to_owned(),
        last_used: value("connection.timestamp")
            .and_then(|time| time.parse().ok())
            .unwrap_or(0),
        personal: matches!(
            value("802-11-wireless-security.key-mgmt"),
            Some("wpa-psk" | "sae")
        ),
        in_keyring: value("802-11-wireless-security.psk-flags").is_some_and(is_agent_owned),
    })
}

/// Reads secret flags like `1 (agent-owned)`. They are a sum of 1 for a secret
/// stored by the desktop, 2 for one that is never stored, and 4 for one that is
/// not needed.
fn is_agent_owned(flags: &str) -> bool {
    let number = flags.split(' ').next().unwrap_or_default();
    number.parse::<u32>().is_ok_and(|flags| flags & 3 == 1)
}

/// Finds the UUID in `Connection 'NAME' (UUID) successfully added.` The name
/// may contain parentheses, so this searches from the end.
pub(crate) fn added_uuid(output: &str) -> Option<&str> {
    let (before, _) = output.rsplit_once(") successfully added")?;
    let (_, uuid) = before.rsplit_once('(')?;
    Some(uuid)
}

/// Whether the password has a form that WPA2 allows: 8 to 63 bytes, or a key
/// of 64 hexadecimal digits. Control characters would break the
/// line-based input of `nmcli`.
pub(crate) fn is_possible_password(password: &str) -> bool {
    let valid_length = match password.len() {
        8..=63 => true,
        64 => password.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    };
    valid_length && !password.contains(char::is_control)
}

/// Builds the `passwd-file` content for `nmcli`.
///
/// `nmcli` strips spaces at both ends and treats `\` as an escape character,
/// so both get a `\` in front.
pub(crate) fn password_file(password: &str) -> String {
    let mut content = String::from("802-11-wireless-security.psk:");
    for c in password.chars() {
        if c == '\\' || c.is_whitespace() {
            content.push('\\');
        }
        content.push(c);
    }
    content.push('\n');
    content
}

/// Joins `nmcli` arguments into one line for logs and errors.
///
/// This crate never passes a password as an argument. As a second line of
/// defence, everything after an argument `password` is replaced by `***`. An
/// SSID `password` hides the argument after it as well, which is harmless.
pub(crate) fn display_args(args: &[&str]) -> String {
    let mut previous = "";
    let mut shown = Vec::with_capacity(args.len());
    for &arg in args {
        shown.push(if previous == "password" { "***" } else { arg });
        previous = arg;
    }
    shown.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(signal: u8, ssid: &str, security: &str) -> AccessPoint {
        AccessPoint {
            signal,
            ssid: ssid.to_owned(),
            security: security.to_owned(),
        }
    }

    #[test]
    fn split_terse_handles_escapes_and_empty_fields() {
        assert_eq!(split_terse(r"70:EXAM\:PLE"), ["70", "EXAM:PLE"]);
        assert_eq!(split_terse(r"a\\:b"), [r"a\", "b"]);
        assert_eq!(split_terse("yes:"), ["yes", ""]);
        assert_eq!(split_terse(""), [""]);
    }

    #[test]
    fn access_points_skip_hidden_networks_and_garbage() {
        let output = "70:Home:WPA2\n50::WPA2\nnonsense\n\n30:Mü\\:l\\\\ler:\n";
        assert_eq!(
            access_points(output),
            [point(70, "Home", "WPA2"), point(30, r"Mü:l\ler", "")]
        );
    }

    #[test]
    fn only_shared_password_networks_are_personal() {
        for security in ["WPA1 WPA2", "WPA2", "WPA2 WPA3", "WPA3"] {
            assert!(point(1, "a", security).is_personal(), "{security}");
        }
        for security in ["", "WEP", "OWE", "WPA2 802.1X"] {
            assert!(!point(1, "a", security).is_personal(), "{security}");
        }
    }

    #[test]
    fn duplicates_keep_the_strongest_signal() {
        let points = vec![
            point(40, "a", ""),
            point(60, "b", ""),
            point(80, "a", ""),
            point(60, "b", ""),
        ];
        assert_eq!(
            strongest_per_ssid(points),
            [point(80, "a", ""), point(60, "b", "")]
        );
        assert_eq!(strongest_per_ssid(vec![]), []);
    }

    #[test]
    fn active_ssids_are_the_yes_lines() {
        assert_eq!(active_ssids("no:a\nyes:b\\:c\nyes:d\n"), ["b:c", "d"]);
        assert!(active_ssids("no:yes\n").is_empty());
        assert!(active_ssids("").is_empty());
    }

    #[test]
    fn wifi_uuids_ignore_other_connection_types() {
        let output = "u1:802-11-wireless\nu2:802-3-ethernet\nu3:vpn\n";
        assert_eq!(wifi_uuids(output), ["u1"]);
    }

    #[test]
    fn profile_reads_unescaped_values() {
        let output = "connection.id:My: name\n\
                      802-11-wireless.ssid:Mü:l\\ler \n\
                      802-11-wireless.mode:infrastructure\n\
                      802-11-wireless-security.key-mgmt:wpa-psk\n\
                      connection.timestamp:17\n";
        assert_eq!(
            profile("u1", output),
            Some(Profile {
                uuid: "u1".to_owned(),
                name: "My: name".to_owned(),
                ssid: "Mü:l\\ler ".to_owned(),
                last_used: 17,
                personal: true,
                in_keyring: false,
            })
        );
    }

    #[test]
    fn passwords_in_the_keyring_are_recognised() {
        for (flags, expected) in [
            ("0", false),
            ("0 (none)", false),
            ("1", true),
            ("1 (agent-owned)", true),
            ("2 (not saved)", false),
            ("3 (agent-owned, not saved)", false),
            ("5 (agent-owned, not required)", true),
            ("", false),
        ] {
            assert_eq!(is_agent_owned(flags), expected, "{flags}");
        }
        let output = "connection.id:a\n802-11-wireless.ssid:a\n\
                      802-11-wireless-security.psk-flags:1\n";
        assert!(profile("u1", output).unwrap().in_keyring);
    }

    #[test]
    fn company_and_open_profiles_are_not_personal() {
        let company = "connection.id:a\n802-11-wireless.ssid:a\n\
                       802-11-wireless-security.key-mgmt:wpa-eap\n";
        let open = "connection.id:a\n802-11-wireless.ssid:a\n\
                    802-11-wireless.mode:infrastructure\n";
        for output in [company, open] {
            assert!(!profile("u1", output).unwrap().personal, "{output}");
        }
    }

    #[test]
    fn profile_ignores_the_own_hotspot() {
        let hotspot = "connection.id:a\n802-11-wireless.ssid:a\n802-11-wireless.mode:ap\n\
                       802-11-wireless-security.key-mgmt:wpa-psk\n";
        for output in [hotspot, ""] {
            assert_eq!(profile("u1", output), None, "{output}");
        }
    }

    #[test]
    fn added_uuid_survives_parentheses_in_the_name() {
        let output = "Connection 'x (y) successfully added' (12-ab) successfully added.\n";
        assert_eq!(added_uuid(output), Some("12-ab"));
        assert_eq!(added_uuid("Error"), None);
    }

    #[test]
    fn password_length_limits() {
        assert!(!is_possible_password(""));
        assert!(!is_possible_password(&"a".repeat(7)));
        assert!(is_possible_password(&"a".repeat(8)));
        assert!(is_possible_password(&"z".repeat(63)));
        assert!(!is_possible_password(&"z".repeat(64)));
        assert!(is_possible_password(&"a".repeat(64)));
        assert!(!is_possible_password(&"a".repeat(65)));
        assert!(!is_possible_password("two\nlines"));
    }

    #[test]
    fn password_file_escapes_spaces_and_backslashes() {
        // This exact password was accepted by nmcli 1.58.1.
        assert_eq!(
            password_file(r"  a\b:=c#\101  "),
            "802-11-wireless-security.psk:\\ \\ a\\\\b:=c#\\\\101\\ \\ \n"
        );
    }

    #[test]
    fn display_args_hides_whatever_follows_password() {
        assert_eq!(display_args(&["a", "password", "secret"]), "a password ***");
        assert_eq!(
            display_args(&["ssid", "password", "password", "secret"]),
            "ssid password *** ***"
        );
        assert_eq!(display_args(&["device", "wifi"]), "device wifi");
        assert_eq!(display_args(&[]), "");
    }
}
