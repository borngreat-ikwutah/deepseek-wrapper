use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, RunEvent, State, Url};

const LOOPBACK_HOST: &str = "127.0.0.1";
const READY_TIMEOUT: Duration = Duration::from_secs(45);
/// How many times we relaunch a server that dies unexpectedly before giving up.
const MAX_RESTARTS: u32 = 5;

/// A running `dsh web` server, owned by the app so it can be reaped on exit.
struct Harness {
    child: Child,
    port: u16,
}

impl Harness {
    fn url(&self) -> String {
        format!("http://{LOOPBACK_HOST}:{}", self.port)
    }

    /// Terminates the whole process group so any grandchildren `dsh` spawns die too.
    fn stop(&mut self) {
        #[cfg(unix)]
        {
            let pid = self.child.id() as i32;
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }

            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }

            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }

        let _ = self.child.wait();
    }
}

type SharedHarness = Arc<Mutex<Option<Harness>>>;

struct AppState {
    harness: SharedHarness,
    shutting_down: Arc<AtomicBool>,
}

fn log_path() -> PathBuf {
    std::env::temp_dir().join("deepseek-harness.log")
}

fn log_stdio() -> (Stdio, Stdio) {
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        Ok(file) => match file.try_clone() {
            Ok(stderr_file) => (Stdio::from(file), Stdio::from(stderr_file)),
            Err(_) => (Stdio::from(file), Stdio::null()),
        },
        Err(_) => (Stdio::null(), Stdio::null()),
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Directories to search for `dsh`/`npm` even when the app is launched from a
/// desktop entry with a minimal, non-login PATH.
fn candidate_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [
            ".npm-global/bin",
            ".local/bin",
            "bin",
            ".bun/bin",
            ".volta/bin",
            ".asdf/shims",
            ".local/share/pnpm",
        ] {
            dirs.push(home.join(rel));
        }

        // nvm keeps each Node version under ~/.nvm/versions/node/<ver>/bin.
        if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            for entry in entries.flatten() {
                dirs.push(entry.path().join("bin"));
            }
        }
    }

    for absolute in ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"] {
        dirs.push(PathBuf::from(absolute));
    }

    dirs
}

fn find_in_candidates(name: &str) -> Option<PathBuf> {
    candidate_bin_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Asks npm where global binaries live, covering installs our static list misses.
fn npm_global_bin() -> Option<PathBuf> {
    let npm = find_in_candidates("npm")?;
    let output = Command::new(npm).args(["prefix", "-g"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let prefix = String::from_utf8(output.stdout).ok()?;
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return None;
    }
    Some(PathBuf::from(prefix).join("bin"))
}

fn resolve_dsh() -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("DSH_BIN") {
        let path = PathBuf::from(&custom);
        return if is_executable(&path) {
            Ok(path)
        } else {
            Err(format!(
                "DSH_BIN does not point to an executable file: {custom}"
            ))
        };
    }

    if let Some(path) = find_in_candidates("dsh") {
        return Ok(path);
    }

    if let Some(bin_dir) = npm_global_bin() {
        let candidate = bin_dir.join("dsh");
        if is_executable(&candidate) {
            return Ok(candidate);
        }
    }

    Err("Could not find the `dsh` executable. Install it with \
         `npm install -g @deepseek-ai/dsh`, or set DSH_BIN to its full path."
        .to_string())
}

fn pick_port() -> Result<u16, String> {
    if let Ok(raw) = std::env::var("DSH_WEB_PORT") {
        let port: u16 = raw
            .trim()
            .parse()
            .map_err(|_| format!("DSH_WEB_PORT is not a valid port: {raw}"))?;
        if port < 1024 {
            return Err("DSH_WEB_PORT must be 1024 or higher.".to_string());
        }
        return Ok(port);
    }

    let listener = std::net::TcpListener::bind((LOOPBACK_HOST, 0))
        .map_err(|err| format!("Could not reserve a loopback port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("Could not read the reserved port: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn spawn_harness() -> Result<Harness, String> {
    let bin = resolve_dsh()?;
    let port = pick_port()?;
    let port_arg = port.to_string();
    let (stdout, stderr) = log_stdio();

    let mut command = Command::new(&bin);
    command
        .arg("web")
        .arg("--host")
        .arg(LOOPBACK_HOST)
        .arg("--port")
        .arg(&port_arg)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .env("NO_COLOR", "1");

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // New process group: lets us signal the server and its children together.
        command.process_group(0);
    }

    let child = command
        .spawn()
        .map_err(|err| format!("Failed to launch {}: {err}", bin.display()))?;

    Ok(Harness { child, port })
}

/// Returns true once the loopback port answers HTTP with a non-5xx status.
fn probe_http(port: u16) -> bool {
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

fn is_loopback_hex(ip_hex: &str) -> bool {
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
/// /proc/net/tcp{,6}. This guards the "never expose the harness on the LAN"
/// guarantee against a CLI that ignores `--host`.
fn assert_loopback_only(port: u16) -> Result<(), String> {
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

fn wait_until_ready(harness: &mut Harness) -> Result<(), String> {
    let deadline = Instant::now() + READY_TIMEOUT;

    while Instant::now() < deadline {
        if let Ok(Some(status)) = harness.child.try_wait() {
            return Err(format!(
                "`dsh web` exited before it was ready ({status}). See {} for details.",
                log_path().display()
            ));
        }

        if probe_http(harness.port) {
            return Ok(());
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    Err(format!(
        "`dsh web` did not become ready within {}s. See {} for details.",
        READY_TIMEOUT.as_secs(),
        log_path().display()
    ))
}

fn start_blocking(shared: &SharedHarness) -> Result<String, String> {
    {
        let guard = shared.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(harness) = guard.as_ref() {
            return Ok(harness.url());
        }
    }

    let mut harness = spawn_harness()?;
    if let Err(err) = wait_until_ready(&mut harness) {
        harness.stop();
        return Err(err);
    }
    if let Err(err) = assert_loopback_only(harness.port) {
        harness.stop();
        return Err(err);
    }

    let url = harness.url();
    *shared.lock().unwrap_or_else(|err| err.into_inner()) = Some(harness);
    Ok(url)
}

fn stop_blocking(shared: &SharedHarness) {
    if let Some(mut harness) = shared.lock().unwrap_or_else(|err| err.into_inner()).take() {
        harness.stop();
    }
}

fn navigate(app: &AppHandle, url: &str) {
    if let Some(window) = app.get_webview_window("main") {
        if let Ok(parsed) = Url::parse(url) {
            let _ = window.navigate(parsed);
        }
    }
}

#[tauri::command]
async fn start_harness(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let shared = state.harness.clone();
    let url = tauri::async_runtime::spawn_blocking(move || start_blocking(&shared))
        .await
        .map_err(|err| format!("Startup task failed: {err}"))??;
    navigate(&app, &url);
    Ok(url)
}

#[tauri::command]
async fn restart_harness(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let shared = state.harness.clone();
    let url = tauri::async_runtime::spawn_blocking(move || {
        stop_blocking(&shared);
        start_blocking(&shared)
    })
    .await
    .map_err(|err| format!("Restart task failed: {err}"))??;
    navigate(&app, &url);
    Ok(url)
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
async fn stop_harness(state: State<'_, AppState>) -> Result<(), String> {
    let shared = state.harness.clone();
    tauri::async_runtime::spawn_blocking(move || stop_blocking(&shared))
        .await
        .map_err(|err| format!("Stop task failed: {err}"))?;
    Ok(())
}

/// Watches the server and relaunches it if it dies unexpectedly.
fn spawn_monitor(app: AppHandle, shared: SharedHarness, shutting_down: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut restarts = 0u32;

        loop {
            std::thread::sleep(Duration::from_secs(2));

            if shutting_down.load(Ordering::SeqCst) {
                return;
            }

            let exited = {
                let mut guard = shared.lock().unwrap_or_else(|err| err.into_inner());
                match guard.as_mut() {
                    Some(harness) => matches!(harness.child.try_wait(), Ok(Some(_))),
                    None => return,
                }
            };

            if !exited {
                continue;
            }

            let _ = shared
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .take();

            if restarts >= MAX_RESTARTS {
                let _ = app.exit(1);
                return;
            }
            restarts += 1;

            if start_blocking(&shared).is_err() {
                let _ = app.exit(1);
                return;
            }

            let url = shared
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .as_ref()
                .map(|harness| harness.url());
            if let Some(url) = url {
                navigate(&app, &url);
            }
        }
    });
}

fn install_signal_handlers(app: &AppHandle) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

    let handle = app.clone();
    std::thread::spawn(move || {
        let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP]) else {
            return;
        };
        if signals.forever().next().is_some() {
            handle.exit(0);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .manage(AppState {
            harness: Arc::new(Mutex::new(None)),
            shutting_down: Arc::new(AtomicBool::new(false)),
        })
        .invoke_handler(tauri::generate_handler![
            start_harness,
            restart_harness,
            stop_harness,
            quit_app
        ])
        .setup(|app| {
            install_signal_handlers(&app.handle().clone());
            let state = app.state::<AppState>();
            spawn_monitor(
                app.handle().clone(),
                state.harness.clone(),
                state.shutting_down.clone(),
            );
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the Tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { .. } | RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.shutting_down.store(true, Ordering::SeqCst);
                if let Some(mut harness) = state
                    .harness
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .take()
                {
                    harness.stop();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hex_detection() {
        assert!(is_loopback_hex("0100007F"));
        assert!(is_loopback_hex("00000000000000000000000001000000"));
        assert!(!is_loopback_hex("00000000"));
        assert!(!is_loopback_hex("0101A8C0"));
    }

    #[test]
    fn probe_reports_http_server_ready() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });

        assert!(probe_http(port));
    }

    #[test]
    fn probe_fails_on_closed_port() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        assert!(!probe_http(port));
    }

    #[test]
    fn assert_loopback_accepts_loopback_listener() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        assert!(assert_loopback_only(port).is_ok());
    }

    #[test]
    fn assert_loopback_rejects_wildcard_listener() {
        let listener = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        let result = assert_loopback_only(port);
        drop(listener);
        assert!(result.is_err(), "wildcard listener must be rejected");
    }
}
