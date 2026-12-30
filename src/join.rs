//! The steps behind the public functions.

use std::collections::HashSet;

use tracing::{debug, info, warn};

use crate::Network;
use crate::cancel::RunningJoin;
use crate::error::{Error, Result};
use crate::nmcli::{Credentials, Nmcli};
use crate::parse::{self, AccessPoint, Profile};

/// A new profile has no password, so the first request is answered with ours
/// and the second one means that it was wrong.
const REJECTED_AT_NEW: usize = 2;

/// With a saved profile, NetworkManager (default `auth-retries` of 3) uses up
/// to three requests to try the old password and then ours. Measured with
/// NetworkManager 1.58.1.
const REJECTED_AT_SAVED: usize = 4;

impl Nmcli {
    /// See [`crate::scan`].
    pub fn scan(&self) -> Result<Vec<Network>> {
        self.request_scan();
        std::thread::sleep(self.scan_wait);
        let points = self.access_points()?;
        let known: HashSet<String> = self
            .profiles()?
            .into_iter()
            .map(|profile| profile.ssid)
            .collect();
        Ok(parse::strongest_per_ssid(points)
            .into_iter()
            .map(|point| Network {
                known: known.contains(&point.ssid),
                ssid: point.ssid,
                signal: point.signal,
            })
            .collect())
    }

    /// See [`crate::active`].
    pub fn active(&self) -> Result<Option<String>> {
        Ok(self.all_active()?.into_iter().next())
    }

    /// The networks of all Wi-Fi cards.
    fn all_active(&self) -> Result<Vec<String>> {
        self.run(&[
            "-t",
            "-f",
            "ACTIVE,SSID",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .map(|output| parse::active_ssids(&output))
    }

    /// See [`crate::join`].
    pub fn join(&self, ssid: &str, password: Option<&str>) -> Result<()> {
        if password.is_some_and(|password| !parse::is_possible_password(password)) {
            return Err(Error::WrongPassword);
        }
        let running = self.joins.start(ssid);
        match self.join_steps(&running, ssid, password) {
            // It can also fail for another reason just before it notices.
            Err(_) if running.is_cancelled() => {
                info!("joining '{ssid}' was cancelled");
                Err(Error::Cancelled)
            }
            result => result,
        }
    }

    fn join_steps(&self, running: &RunningJoin, ssid: &str, password: Option<&str>) -> Result<()> {
        if self.all_active()?.iter().any(|active| active == ssid) {
            info!("already connected to '{ssid}'");
            return Ok(());
        }
        let points = self.find(running, ssid)?;
        // Of several profiles, the one used last is most likely to work.
        let saved = self
            .profiles_of(ssid)?
            .into_iter()
            .max_by_key(|profile| profile.last_used);

        running.check()?;
        info!("connecting to '{ssid}' ...");
        match (saved, password) {
            (Some(profile), password) => {
                let credentials = password.map(|password| Credentials {
                    password,
                    rejected_at: REJECTED_AT_SAVED,
                });
                self.activate(running, &profile, credentials)?;
            }
            (None, _) if !points.iter().any(AccessPoint::is_personal) => {
                return Err(Error::Other(
                    "only networks with WPA-Personal security are supported".to_owned(),
                ));
            }
            (None, None) => return Err(Error::PasswordRequired),
            (None, Some(password)) => self.join_new(running, ssid, password)?,
        }
        info!("connected to '{ssid}'");
        Ok(())
    }

    /// See [`crate::forget`].
    pub fn forget(&self, ssid: &str) -> Result<()> {
        // Otherwise it could save the network again.
        self.joins.cancel(ssid);
        for profile in self.profiles_of(ssid)? {
            self.delete(&profile.uuid)?;
        }
        Ok(())
    }

    /// See [`crate::leave`].
    pub fn leave(&self, ssid: &str) -> Result<()> {
        self.joins.cancel(ssid);
        for profile in self.active_profiles_of(ssid)? {
            if let Err(error) = self.run(&["connection", "down", "uuid", &profile.uuid]) {
                // It may have ended by itself in the meantime.
                if self.active_profiles_of(ssid)?.contains(&profile) {
                    return Err(error);
                }
                debug!("'{ssid}' was no longer connected: {error}");
            }
        }
        Ok(())
    }

    /// Creates a profile and connects with it. If that fails, the profile is
    /// deleted again.
    fn join_new(&self, running: &RunningJoin, ssid: &str, password: &str) -> Result<()> {
        let output = self.run(&[
            "connection",
            "add",
            "type",
            "wifi",
            "con-name",
            ssid,
            "ifname",
            "*",
            "ssid",
            ssid,
            "802-11-wireless-security.key-mgmt",
            "wpa-psk",
            "connection.autoconnect",
            "no",
        ])?;
        let uuid = parse::added_uuid(&output)
            .ok_or_else(|| Error::Other(format!("unexpected answer of nmcli: {output}")))?;
        let profile = Profile {
            uuid: uuid.to_owned(),
            name: ssid.to_owned(),
            ssid: ssid.to_owned(),
            last_used: 0,
            personal: true,
            in_keyring: false,
        };
        let result = self.activate(
            running,
            &profile,
            Some(Credentials {
                password,
                rejected_at: REJECTED_AT_NEW,
            }),
        );
        if result.is_err()
            && let Err(error) = self.delete(uuid)
        {
            // The reason why joining failed matters more to the caller.
            warn!("could not delete the new profile {uuid}: {error}");
        }
        result
    }

    fn delete(&self, uuid: &str) -> Result<()> {
        self.run(&["connection", "delete", "uuid", uuid]).map(drop)
    }

    /// Asks for a new scan, which takes about [`Nmcli::scan_wait`].
    fn request_scan(&self) {
        // Refused if a scan is running or Wi-Fi is off. Then the last results
        // are used.
        if let Err(error) = self.run(&["device", "wifi", "rescan"]) {
            debug!("no new scan: {error}");
        }
    }

    fn access_points(&self) -> Result<Vec<AccessPoint>> {
        self.run(&[
            "-t",
            "-f",
            "SIGNAL,SSID,SECURITY",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .map(|output| parse::access_points(&output))
    }

    /// Access points of one network. Scans only if it is not in the last
    /// results.
    fn find(&self, running: &RunningJoin, ssid: &str) -> Result<Vec<AccessPoint>> {
        let visible = || -> Result<Vec<AccessPoint>> {
            let mut points = self.access_points()?;
            points.retain(|point| point.ssid == ssid);
            Ok(points)
        };
        let mut points = visible()?;
        if points.is_empty() {
            self.request_scan();
            running.wait(self.scan_wait)?;
            points = visible()?;
        }
        if points.is_empty() {
            return Err(Error::NetworkNotFound);
        }
        Ok(points)
    }

    /// All saved WPA-Personal profiles.
    fn profiles(&self) -> Result<Vec<Profile>> {
        let mut profiles = self.read_profiles(&["-t", "-f", "UUID,TYPE", "connection", "show"])?;
        profiles.retain(|profile| profile.personal);
        Ok(profiles)
    }

    /// Profiles of any kind that are connected to the network or are just
    /// connecting.
    fn active_profiles_of(&self, ssid: &str) -> Result<Vec<Profile>> {
        let mut profiles =
            self.read_profiles(&["-t", "-f", "UUID,TYPE", "connection", "show", "--active"])?;
        profiles.retain(|profile| profile.ssid == ssid);
        Ok(profiles)
    }

    /// Reads the details of all Wi-Fi profiles in the output of `list`.
    fn read_profiles(&self, list: &[&str]) -> Result<Vec<Profile>> {
        let list = self.run(list)?;
        let mut profiles = Vec::new();
        for uuid in parse::wifi_uuids(&list) {
            let details = self.run(&[
                "-t",
                "-f",
                "connection.id,802-11-wireless.ssid,802-11-wireless.mode,\
                 802-11-wireless-security.key-mgmt,802-11-wireless-security.psk-flags,\
                 connection.timestamp",
                "connection",
                "show",
                "uuid",
                &uuid,
            ]);
            match details {
                Ok(details) => profiles.extend(parse::profile(&uuid, &details)),
                Err(error @ Error::BackendMissing(_)) => return Err(error),
                // Probably deleted since the list was made.
                Err(error) => debug!("skipping profile {uuid}: {error}"),
            }
        }
        Ok(profiles)
    }

    /// Profiles are found by SSID, because their name can be changed freely.
    fn profiles_of(&self, ssid: &str) -> Result<Vec<Profile>> {
        let mut profiles = self.profiles()?;
        profiles.retain(|profile| profile.ssid == ssid);
        Ok(profiles)
    }
}

#[cfg(test)]
#[cfg(unix)] // the fake nmcli is a shell script
#[path = "join_tests.rs"]
mod tests;
