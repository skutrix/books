//! The local port the app and its MCP endpoint are on. It is kept with the
//! books, like the tokens of the assistants that connect to it, so the desktop
//! app and the headless server are found at the same address.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};

pub const DEFAULT_PORT: u16 = 47615;

/// Ports browsers refuse to call, the app's own window included (the Fetch standard's "bad ports" from 1024 up).
const BLOCKED: [u16; 19] = [1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080];

#[derive(Debug, thiserror::Error)]
#[error("Port {port} cannot be used: {why}")]
pub struct Unavailable {
    pub port: u16,
    pub why: String,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    port: u16,
}

/// The port chosen for these books, or the usual one.
pub fn saved(dir: &Path) -> u16 {
    let chosen = std::fs::read(dir.join("server.json")).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    chosen.map(|s| s.port).filter(|p| allowed(*p).is_ok()).unwrap_or(DEFAULT_PORT)
}

pub fn save(dir: &Path, port: u16) -> std::io::Result<()> {
    std::fs::write(dir.join("server.json"), serde_json::to_vec_pretty(&Saved { port }).expect("the port serializes"))
}

/// The port these books were last served on, and the name that server gives at `/health`. It may have ended since,
/// and another program, or Skutrix Books with other books, may answer there now.
pub fn running(dir: &Path) -> Option<(u16, String)> {
    let noted = std::fs::read_to_string(dir.join("running.port")).ok()?;
    let (port, instance) = noted.trim().split_once(' ')?;
    Some((port.parse().ok()?, instance.into()))
}

pub fn note_running(dir: &Path, port: u16, instance: &str) -> std::io::Result<()> {
    std::fs::write(dir.join("running.port"), format!("{port} {instance}"))
}

pub fn allowed(port: u16) -> Result<(), Unavailable> {
    let why = if port < 1024 {
        "choose a number from 1024 to 65535"
    } else if BLOCKED.contains(&port) {
        "browsers do not connect to it"
    } else {
        return Ok(());
    };
    Err(Unavailable { port, why: why.into() })
}

/// Takes the port, unless another program is on it.
pub async fn listen(addr: SocketAddr) -> Result<TcpListener, Unavailable> {
    let unavailable = |why: String| Unavailable { port: addr.port(), why };
    let taken = "another program is using it";
    if addr.port() != 0 {
        // Windows lets a program take 127.0.0.1 while another has the same port on all addresses, and
        // would then send that program's callers here. So whoever answers has it.
        let ip = if addr.ip().is_unspecified() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { addr.ip() };
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(200), TcpStream::connect((ip, addr.port()))).await {
            return Err(unavailable(taken.into()));
        }
    }
    TcpListener::bind(addr).await.map_err(|e| {
        unavailable(match e.kind() {
            ErrorKind::AddrInUse => taken.into(),
            ErrorKind::PermissionDenied => "the system does not allow it".into(),
            _ => e.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_port_in_use_is_refused_even_when_the_other_program_has_all_addresses() {
        for ip in [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED] {
            let other = TcpListener::bind((ip, 0)).await.unwrap();
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, other.local_addr().unwrap().port()));
            assert!(listen(addr).await.unwrap_err().to_string().contains("another program"), "{ip}");
            drop(other);
            listen(addr).await.unwrap();
        }
    }

    #[test]
    fn the_choice_is_kept_and_a_bad_one_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saved(dir.path()), DEFAULT_PORT);
        save(dir.path(), 48000).unwrap();
        assert_eq!(saved(dir.path()), 48000);
        for bad in [0, 80, 6000] {
            assert!(allowed(bad).is_err());
            save(dir.path(), bad).unwrap();
            assert_eq!(saved(dir.path()), DEFAULT_PORT);
        }
    }
}
