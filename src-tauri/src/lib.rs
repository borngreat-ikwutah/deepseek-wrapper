mod health;
mod links;
mod process;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, RunEvent, State, Url};

use crate::process::Harness;

/// How many times we relaunch a server that dies unexpectedly before giving up.
const MAX_RESTARTS: u32 = 5;

type SharedHarness = Arc<Mutex<Option<Harness>>>;

struct AppState {
    harness: SharedHarness,
    shutting_down: Arc<AtomicBool>,
}

fn wait_until_ready(harness: &mut Harness) -> Result<(), String> {
    let port = harness.port();
    health::wait_for_server(port, health::STARTUP_TIMEOUT, || {
        harness.has_exited().map(|status| {
            format!(
                "`dsh web` exited before it was ready ({status}). See {} for details.",
                process::log_path().display()
            )
        })
    })
}

fn spawn_harness() -> Result<Harness, String> {
    let env = process::resolve_environment()?;
    health::check_node(&env)?;
    let port = process::pick_port()?;
    process::spawn(&env, port)
}

fn start_blocking(shared: &SharedHarness) -> Result<String, String> {
    {
        let guard = shared.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(harness) = guard.as_ref() {
            return Ok(harness.navigate_url());
        }
    }

    let mut harness = spawn_harness()?;
    if let Err(err) = wait_until_ready(&mut harness) {
        harness.stop();
        return Err(err);
    }
    if let Err(err) = health::assert_loopback_only(harness.port()) {
        harness.stop();
        return Err(err);
    }

    // `dsh web` prints its token URL as it starts listening; the bare URL
    // only serves an auth-required page, so give the capture thread a brief
    // chance to deliver it before handing back the navigation target.
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.navigate_url() == harness.url() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }

    let url = harness.navigate_url();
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
                    Some(harness) => harness.has_exited(),
                    None => return,
                }
            };

            if exited.is_none() {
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
                .map(|harness| harness.navigate_url());
            if let Some(url) = url {
                navigate(&app, &url);
            }
        }
    });
}

/// Builds the main window in code so navigation and new-window requests can be
/// intercepted. The window comes from the config with `create: false`, which
/// keeps its label and sizing in one place.
fn build_main_window(app: &tauri::App) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)?;

    tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
        .on_navigation(|url| {
            if links::is_internal_scheme(url.scheme()) || links::is_internal_host(url.host_str()) {
                return true;
            }
            links::open_external(url.as_str());
            false
        })
        .on_new_window(|url, _features| {
            if !links::is_internal_scheme(url.scheme()) {
                links::open_external(url.as_str());
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .build()?;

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
            shutting_down: Arc::new(AtomicBool::new(false)),
        })
        .invoke_handler(tauri::generate_handler![
            start_harness,
            restart_harness,
            stop_harness,
            quit_app
        ])
        .setup(|app| {
            build_main_window(app)?;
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
