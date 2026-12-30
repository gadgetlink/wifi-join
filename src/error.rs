//! The error type of the crate.

/// Everything that can go wrong. No variant ever contains the password.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The system's Wi-Fi management could not be started, most likely
    /// because it is not installed. On Linux this is the program `nmcli` of
    /// NetworkManager. Contains the error of the OS.
    #[error("cannot run the system's Wi-Fi management (on Linux: nmcli of NetworkManager): {0}")]
    BackendMissing(#[source] std::io::Error),
    /// The network is not in range, or Wi-Fi is switched off.
    #[error("Wi-Fi network not found")]
    NetworkNotFound,
    /// The given password was rejected. Also returned without trying if it
    /// does not have 8 to 63 bytes or 64 hexadecimal digits. WPA3 alone would
    /// allow other lengths, but this crate does not support them.
    #[error("wrong Wi-Fi password")]
    WrongPassword,
    /// No password was given, and there is no saved one or the saved one is
    /// no longer accepted.
    #[error("a Wi-Fi password is required")]
    PasswordRequired,
    /// [`leave`](crate::leave) or [`forget`](crate::forget) was called for the
    /// same network while joining.
    #[error("joining the Wi-Fi network was cancelled")]
    Cancelled,
    /// Any other failure, with a description for logs. The text may change
    /// between versions, do not match on it.
    #[error("{0}")]
    Other(String),
}

/// Shorthand for results of this crate.
pub type Result<T> = std::result::Result<T, Error>;
