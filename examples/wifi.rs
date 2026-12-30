//! Command line access to the library, for trying it out:
//!
//! ```text
//! cargo run --example wifi -- scan
//! cargo run --example wifi -- active
//! cargo run --example wifi -- join "My Network"             # known network
//! cargo run --example wifi -- join "My Network" --password  # asks for it
//! cargo run --example wifi -- leave "My Network"
//! cargo run --example wifi -- forget "My Network"
//! ```
//!
//! `join`, `leave` and `forget` change the computer's Wi-Fi connection.

use std::error::Error;
use std::time::Instant;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let start = Instant::now();
    let result = match args[..] {
        ["scan"] => wifi_join::scan().map(|networks| {
            for network in networks {
                let known = if network.known { "known" } else { "" };
                println!("{:3} %  {:5}  {}", network.signal, known, network.ssid);
            }
        }),
        ["active"] => wifi_join::active().map(|ssid| println!("{ssid:?}")),
        ["join", ssid] => wifi_join::join(ssid, None),
        ["join", ssid, "--password"] => wifi_join::join(ssid, Some(&read_password()?)),
        ["leave", ssid] => wifi_join::leave(ssid),
        ["forget", ssid] => wifi_join::forget(ssid),
        _ => {
            return Err(
                "usage: scan | active | join SSID [--password] | leave SSID | forget SSID".into(),
            );
        }
    };
    eprintln!("finished after {:.1} s", start.elapsed().as_secs_f32());
    Ok(result?)
}

/// Reads the password from standard input, so that it does not end up in the
/// process list or the shell history. It is visible while typing.
fn read_password() -> std::io::Result<String> {
    eprint!("Password (visible): ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}
