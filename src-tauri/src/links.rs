//! Deciding what stays in the webview and what belongs to the desktop browser.
//!
//! The harness UI is a web app, so its links are web links. Tauri leaves both
//! navigation and `window.open` to the app: without a handler, plain links
//! replace the harness page and `window.open` is dropped. Everything that is
//! not the local harness or an internal scheme is handed to the OS instead.

use std::process::{Command, Stdio};

/// Schemes that must load inside the webview (Tauri assets, blank pages, and
/// in-memory documents). Anything else is treated as a real web URL.
pub fn is_internal_scheme(scheme: &str) -> bool {
    matches!(scheme, "tauri" | "about" | "data" | "blob")
}

/// Hosts that belong to the local harness. The wrapper only ever binds
/// `dsh web` to loopback, so any loopback host is fair game.
pub fn is_loopback_host(host: Option<&str>) -> bool {
    matches!(
        host,
        Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("[::1]")
    )
}

/// Hosts that are the app itself rather than the outside world. Windows serves
/// the app protocol from `http://tauri.localhost`, so it must stay internal too.
pub fn is_internal_host(host: Option<&str>) -> bool {
    is_loopback_host(host) || host == Some("tauri.localhost")
}

/// Sends a URL to the desktop's default handler (normally the browser).
/// Spawned detached so a slow or missing opener never blocks the UI thread.
pub fn open_external(url: &str) {
    #[cfg(target_os = "linux")]
    let candidates: &[(&str, &[&str])] = &[("xdg-open", &[]), ("gio", &["open"])];
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("open", &[])];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[("cmd", &["/C", "start", ""])];

    for (program, args) in candidates {
        let spawned = Command::new(program)
            .args(*args)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        if spawned.is_ok() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts_stay_internal() {
        assert!(is_loopback_host(Some("127.0.0.1")));
        assert!(is_loopback_host(Some("localhost")));
        assert!(is_loopback_host(Some("::1")));
        assert!(!is_loopback_host(Some("example.com")));
        assert!(!is_loopback_host(None));
        assert!(is_internal_host(Some("tauri.localhost")));
        assert!(!is_internal_host(Some("example.com")));
    }

    #[test]
    fn internal_schemes_are_recognised() {
        assert!(is_internal_scheme("tauri"));
        assert!(is_internal_scheme("about"));
        assert!(is_internal_scheme("data"));
        assert!(is_internal_scheme("blob"));
        assert!(!is_internal_scheme("https"));
    }
}
