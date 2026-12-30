//! Find, join, leave and forget Wi-Fi networks with a shared password
//! (WPA-Personal: WPA2 and WPA3).
//!
//! Works on Linux with NetworkManager. Elsewhere every function returns
//! [`Error::BackendMissing`].
//!
//! ```no_run
//! use wifi_join::Error;
//!
//! # fn ask_user() -> String { String::new() }
//! // Known networks need no password.
//! let mut result = wifi_join::join("My Network", None);
//! while let Err(Error::PasswordRequired | Error::WrongPassword) = result {
//!     result = wifi_join::join("My Network", Some(&ask_user()));
//! }
//! # result?;
//! # Ok::<(), Error>(())
//! ```
//!
//! - All functions *block* until the system has answered, [`join`] for up to
//!   90 seconds. In async code or a GUI, call them on another thread, e.g.
//!   with `tokio::task::spawn_blocking`.
//! - Run only one [`join`] at a time. NetworkManager accepts passwords from
//!   only one `nmcli` per user, so a second one fails.
//! - Passwords are never part of command lines, logs or errors. Only
//!   NetworkManager saves them, in its own profile.

mod cancel;
mod error;
mod join;
mod keyring;
mod monitor;
mod nmcli;
mod parse;

pub use error::{Error, Result};

use nmcli::Nmcli;

/// A Wi-Fi network in range.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Network {
    /// The name of the network.
    pub ssid: String,
    /// Signal strength in percent.
    pub signal: u8,
    /// Whether it is saved on this computer, so that [`join`] can be tried
    /// without a password.
    pub known: bool,
}

/// Scans for networks, strongest signal first. Each SSID appears once.
///
/// Takes a little over 3 seconds. The list is empty if Wi-Fi is switched off,
/// and can be incomplete shortly after it was switched on.
/// Networks that cannot be joined with this crate (open or company networks)
/// are included, hidden ones are not.
pub fn scan() -> Result<Vec<Network>> {
    Nmcli::system().scan()
}

/// Returns the SSID of the network the computer is connected to, if any.
/// A connection that is still being established does not count. If several
/// Wi-Fi cards are connected, it is the network of one of them.
pub fn active() -> Result<Option<String>> {
    Nmcli::system().active()
}

/// Joins a network and waits until the connection is ready.
///
/// `password` can be `None` for a known network. Does nothing if the computer
/// is already connected to `ssid`, with any of its Wi-Fi cards.
///
/// - A new network is saved, but the computer will not join it on its own
///   later. If joining fails, it is not saved.
/// - A known network stays saved in any case. If its saved password still
///   works, a different `password` is ignored. If not, `password` replaces
///   it, *even if it is wrong too*. A password in the desktop's keyring is not
///   replaced: `password` is then used once, instead of the saved one.
/// - Replacing an outdated saved password takes up to half a minute.
/// - The previous network is left, unless another Wi-Fi card is free to join.
///   The system may or may not return to it if joining fails.
///
/// # Errors
///
/// - [`Error::NetworkNotFound`]: not in range, or Wi-Fi is off.
/// - [`Error::PasswordRequired`]: `password` is `None`, and there is no saved
///   password or it is no longer accepted. If the desktop's keyring keeps the
///   password, it gets 2 seconds to provide it. That may be too short if the
///   keyring is locked.
/// - [`Error::WrongPassword`]: `password` was rejected. This takes about 5 to
///   10 seconds for a new network and up to half a minute for a known one.
///   Returned at once if this crate does not support such a `password`, e.g.
///   because it is too short, even if it would not be needed.
/// - [`Error::Cancelled`]: [`leave`] or [`forget`] was called for `ssid` in the
///   meantime.
/// - [`Error::Other`]: e.g. an open network, or no IP address was assigned.
pub fn join(ssid: &str, password: Option<&str>) -> Result<()> {
    Nmcli::system().join(ssid, password)
}

/// Leaves a network but keeps it saved, so that [`join`] works again without a
/// password.
///
/// Also cancels a [`join`] of this network that is running on another thread,
/// no matter how far it has got. It returns [`Error::Cancelled`], and a network
/// that was new is not saved. `leave` waits for that, so [`join`] can be called
/// again right afterwards. Not affected is a [`join`] that has not begun yet,
/// for example because its thread is still starting. A [`join`] in another
/// process is stopped only if it is already connecting, and fails with
/// [`Error::Other`].
///
/// Otherwise does nothing if the computer is not connected to `ssid`. This way, a
/// program that cleans up cannot disconnect a network which the computer has
/// changed to in the meantime. Unlike [`join`], this works for open and
/// company networks as well.
///
/// The system decides what happens next. NetworkManager joins another network
/// in range that is allowed to connect automatically, usually the previous
/// one. It normally does not return to `ssid` on its own until that is joined
/// again. To return to a certain network, remember
/// [`active`] before joining, and [`join`] it after leaving.
pub fn leave(ssid: &str) -> Result<()> {
    Nmcli::system().leave(ssid)
}

/// Deletes everything saved for a WPA-Personal network, including its
/// password. Disconnects if it is in use. Succeeds if nothing is saved.
///
/// Also cancels a running [`join`] of this network, in the same way as
/// [`leave`].
pub fn forget(ssid: &str) -> Result<()> {
    Nmcli::system().forget(ssid)
}
