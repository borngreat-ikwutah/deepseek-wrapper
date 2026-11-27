use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, RunEvent, State, Url};

const LOOPBACK_HOST: &str = "127.0.0.1";
const READY_TIMEOUT: Duration = Duration::from_secs(45);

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

fn resolve_dsh() -> Result<PathBuf, String> {
    if let Ok(custom) = std::env::var("DSH_BIN") {
        let path = PathBuf::from(&custom);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("DSH_BIN points to a missing file: {custom}"))
        };
    }

    let path_var = std::env::var_os("PATH")
        .ok_or_else(|| "PATH is not set, cannot locate `dsh`.".to_string())?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("dsh");
        if candidate.is_file() {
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
        })
        .invoke_handler(tauri::generate_handler![
            start_harness,
            restart_harness,
            stop_harness,
            quit_app
        ])
        .setup(|app| {
            install_signal_handlers(&app.handle().clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the Tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { .. } | RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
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
