# wifi-join

[![CI](https://github.com/gadgetlink/wifi-join/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/gadgetlink/wifi-join/actions/workflows/ci.yml)
[![Rust version](https://img.shields.io/badge/dynamic/toml?url=https://raw.githubusercontent.com/gadgetlink/wifi-join/main/Cargo.toml&query=%24.package.rust-version&suffix=%2B&label=rust&color=blue)](Cargo.toml)
[![License](https://img.shields.io/github/license/gadgetlink/wifi-join)](LICENSE)

A small Rust library that finds Wi-Fi networks, joins, leaves and forgets them.
Made for programs that talk to devices with their own Wi-Fi hotspot.

The password is never visible in the process list, logs or error messages.

## Requirements

- Rust 1.88 or newer.
- Linux with NetworkManager and its program `nmcli`. Other systems are not
  supported yet, all functions return `Error::BackendMissing` there.
- Networks with a shared password (WPA2 or WPA3-Personal). Open networks,
  company networks (802.1X) and hidden SSIDs are not supported.

## Example

```rust
use wifi_join::Error;

for network in wifi_join::scan()? {
    println!("{} ({} %)", network.ssid, network.signal);
}

match wifi_join::join("My Network", None) {
    Ok(()) => println!("connected"),
    // Ask the user, then call join("My Network", Some(&password)).
    Err(Error::PasswordRequired | Error::WrongPassword) => println!("password needed"),
    Err(error) => return Err(error),
}
```

| Function | Purpose |
| --- | --- |
| `scan()` | Networks in range, strongest first, each SSID once |
| `active()` | SSID of the current network |
| `join(ssid, password)` | Join a new network, or a known one without a password |
| `leave(ssid)` | Disconnect or cancel a running `join`, but keep a known network saved |
| `forget(ssid)` | Delete the saved network |

To try it out, see [`examples/wifi.rs`](examples/wifi.rs):

```sh
cargo run --example wifi -- scan
```

## Good to know

- All functions block, `join` for up to 90 seconds. Call them on another
  thread in a GUI or async program, and run only one `join` at a time.
- To cancel a running `join`, call `leave` or `forget` with the same SSID on
  another thread. `join` then returns `Error::Cancelled`.
- Joining leaves the current network. The hotspot of a device usually has no
  internet access.
- Right after Wi-Fi is switched on, or a hotspot appears, the first scan can
  miss networks. Offer to scan again.
- A known network whose password has changed takes up to half a minute,
  because NetworkManager tries the old password first.
- After `leave`, the system decides what happens. NetworkManager usually returns
  to the previous network if that may connect automatically.
- New networks are saved, but the computer does not join them on its own.
- If a saved password is outdated, NetworkManager lets the desktop ask for a new
  one. `join` ends the attempt at once and returns `PasswordRequired`, so that
  no dialog of the desktop gets in the way of yours.
- A wrong password for a known network replaces the saved one.
- The desktop can keep a password in its own keyring instead of NetworkManager
  ("only for this user"). `join` without a password then waits up to 2 seconds
  for the keyring. If it does not have the password, the desktop's password
  dialog is open for that time. A locked keyring counts as `PasswordRequired`.
  A password given to `join` is used once and not saved in the keyring.
- If the program is killed while joining a new network, its saved profile can
  be left behind. `forget` removes it.

## How it works

`join` runs `nmcli connection up uuid <uuid> passwd-file /dev/stdin` and writes
the password to standard input. `nmcli` does not report a wrong password: it
offers the same one again until its time limit of 90 seconds. The library
therefore watches `nmcli device monitor` and stops as soon as NetworkManager
asks for the password once too often. A request after 23 seconds or more does
not count: that is NetworkManager's time limit for a network that no longer
answers.

This count assumes the default of NetworkManager's `connection.auth-retries`.
With a higher value, a changed password of a known network can be reported as
wrong although it is correct.

## Status

| What | State |
| --- | --- |
| Order and content of the `nmcli` calls | automated tests with a stand-in for `nmcli` |
| Scan, join (WPA2, WPA3), wrong and changed password, leave, cancel, forget | tried by hand with NetworkManager 1.58.1 and simulated radios |
| All functions with the WPA2 hotspot of an Insta360 X5 | tried by hand on Fedora 45 with an Intel Wi-Fi card |
| WPA3 and other devices on real hardware | not tested |
| Other versions of NetworkManager | not tested |
| Password in the desktop's keyring: right, outdated, missing | tried by hand with GNOME 51, not tested with KDE Plasma |
| No password dialog of the desktop appears if a saved password is outdated | tried by hand with GNOME 51, not tested with KDE Plasma |

## License

[MIT](LICENSE)
