//! Node.js prerequisite checks, readiness polling, and loopback verification.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::process::{parse_version, Environment};

pub const MIN_NODE_VERSION: (u64, u64, u64) = (22, 19, 0);
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);

/// Ensures Node.js is present and new enough to run the harness.
pub fn check_node(env: &Environment) -> Result<(), String> {
    let Some(node) = env.node.as_ref() else {
        return Err("Node.js was not found. Install Node.js 22.19.0 or newer from \
                    https://nodejs.org, then retry."
            .to_string());
    };

    let output = Command::new(node)
        .arg("--version")
        .output()
        .map_err(|err| format!("Could not run `node --version`: {err}"))?;

    if !output.status.success() {
        return Err("`node --version` failed. Check your Node.js installation.".to_string());
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    let raw = raw.trim();
    let version = parse_version(raw)
        .ok_or_else(|| format!("Could not parse the Node.js version: {raw}"))?;

    if version < MIN_NODE_VERSION {
        return Err(format!(
            "Node.js {}.{}.{} or newer is required, but {}.{}.{} was found. \
             Upgrade Node.js from https://nodejs.org, then retry.",
            MIN_NODE_VERSION.0,
            MIN_NODE_VERSION.1,
            MIN_NODE_VERSION.2,
            version.0,
            version.1,
            version.2
        ));
    }

    Ok(())
}

/// Returns true once `127.0.0.1:<port>` answers HTTP with a non-5xx status.
/// A bare TCP connect is not enough: the port can accept connections before the
/// server can actually serve the UI.
pub fn probe_http(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));

    let request = b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    if stream.write_all(request).is_err() {
        return false;
    }

    let mut buf = [0u8; 128];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => String::from_utf8_lossy(&buf[..n])
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .map(|status| status < 500)
            .unwrap_or(false),
        _ => false,
    }
}

/// Polls the server until it answers with a usable HTTP response or `timeout`
/// elapses. `abort` can return an error string to stop early (e.g. the child
/// exited or the app is shutting down).
pub fn wait_for_server<F>(port: u16, timeout: Duration, mut abort: F) -> Result<(), String>
where
    F: FnMut() -> Option<String>,
{
    let deadline = Instant::now() + timeout;

    loop {
        if let Some(reason) = abort() {
            return Err(reason);
        }

        if probe_http(port) {
            return Ok(());
        }

        if Instant::now() >= deadline {
            return Err(format!(
                "DeepSeek Harness did not become ready within {} seconds. \
                 See {} for details, then retry.",
                timeout.as_secs(),
                crate::process::log_path().display()
            ));
        }

        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(crate) fn is_loopback_hex(ip_hex: &str) -> bool {
    match ip_hex.len() {
        8 => ip_hex.eq_ignore_ascii_case("0100007F"), // 127.0.0.1
        32 => {
            // ::1, or an IPv4-mapped 127.0.0.1.
            ip_hex.eq_ignore_ascii_case("00000000000000000000000001000000")
                || ip_hex.eq_ignore_ascii_case("0000000000000000FFFF00000100007F")
        }
        _ => false,
    }
}

/// Confirms the listening socket for `port` is bound to loopback only, using
/// `/proc/net/tcp{,6}`. Guards the "never expose the harness on the LAN" rule
/// against a CLI that binds a wildcard address.
pub fn assert_loopback_only(port: u16) -> Result<(), String> {
    let mut found = false;
    let mut exposed = Vec::new();

    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(content) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in content.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 4 || cols[3] != "0A" {
                continue; // state 0A = LISTEN
            }
            let Some((ip_hex, port_hex)) = cols[1].split_once(':') else {
                continue;
            };
            let Ok(listen_port) = u16::from_str_radix(port_hex, 16) else {
                continue;
            };
            if listen_port != port {
                continue;
            }
            found = true;
            if !is_loopback_hex(ip_hex) {
                exposed.push(ip_hex.to_string());
            }
        }
    }

    if !found {
        return Err(format!(
            "No listening socket was found on port {port} after startup; refusing to continue."
        ));
    }
    if !exposed.is_empty() {
        return Err(format!(
            "`dsh web` bound to a non-loopback address ({}) on port {port}; refusing to expose it.",
            exposed.join(", ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_loopback_hex() {
        assert!(is_loopback_hex("0100007F"));
        assert!(is_loopback_hex("00000000000000000000000001000000"));
        assert!(!is_loopback_hex("00000000"));
        assert!(!is_loopback_hex("0101A8C0"));
    }

    #[test]
    fn wait_finds_live_listener() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });

        assert!(wait_for_server(port, Duration::from_secs(1), || None).is_ok());
    }

    #[test]
    fn wait_does_not_accept_a_server_error() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\n\r\n");
            }
        });

        assert!(!probe_http(port));
    }

    #[test]
    fn probe_fails_on_closed_port() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        assert!(!probe_http(port));
    }

    #[test]
    fn wait_times_out_on_closed_port() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(wait_for_server(port, Duration::from_millis(50), || None).is_err());
    }

    #[test]
    fn wait_aborts_with_reason() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let result = wait_for_server(port, Duration::from_secs(5), || {
            Some("aborted".to_string())
        });
        assert_eq!(result.unwrap_err(), "aborted");
    }

    #[test]
    fn loopback_check_accepts_loopback_listener() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(assert_loopback_only(port).is_ok());
    }

    #[test]
    fn loopback_check_rejects_wildcard_listener() {
        let listener = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let result = assert_loopback_only(port);
        drop(listener);
        assert!(result.is_err(), "wildcard listener must be rejected");
    }
}
