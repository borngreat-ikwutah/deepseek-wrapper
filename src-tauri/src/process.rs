//! Locating the harness, resolving the GUI environment, and owning the child.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const LOOPBACK_HOST: &str = "127.0.0.1";
const LOG_FILE: &str = "deepseek-harness.log";
const LINK_PATCH_FILE: &str = "deepseek-harness-web-patch.yml";

/// Where the harness should send a chat link by default. `new-tab` lets the
/// desktop shell hand the URL to the system browser; `sidebar` keeps the
/// harness's own in-app browser.
fn link_opening() -> &'static str {
    match std::env::var("DSH_LINK_OPENING").as_deref().map(str::trim) {
        Ok("sidebar") => "sidebar",
        _ => "new-tab",
    }
}

/// Writes an overlay that sets the web UI's link destination. The harness
/// stores this as a default, so a choice made in its own settings still wins.
fn write_link_patch() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(LINK_PATCH_FILE);
    let body = format!(
        "- id: ui-chat\n  name: '@deepseek-ai/dsh-client-ui-chat'\n  config:\n    linkOpening: {}\n",
        link_opening()
    );
    std::fs::write(&path, body)
        .map_err(|err| format!("Could not write the harness link patch: {err}"))?;
    Ok(path)
}

/// Tool locations plus the PATH we hand to the child process.
pub struct Environment {
    pub path: OsString,
    pub node: Option<PathBuf>,
    pub dsh: Option<PathBuf>,
    pub npx: Option<PathBuf>,
}

/// A running `dsh web` process owned by the app.
pub struct Harness {
    child: Child,
    port: u16,
    /// URL with the auth token that `dsh web` prints at startup, once seen.
    printed_url: Arc<Mutex<Option<String>>>,
}

impl Harness {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> String {
        format!("http://{LOOPBACK_HOST}:{}", self.port)
    }

    /// URL the window should navigate to: the printed token URL when `dsh`
    /// has announced one (the bare URL only serves an auth-required page),
    /// otherwise the bare loopback URL.
    pub fn navigate_url(&self) -> String {
        self.printed_url
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
            .unwrap_or_else(|| self.url())
    }

    pub fn has_exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Terminates the whole process group so any grandchildren die too.
    pub fn stop(&mut self) {
        #[cfg(unix)]
        {
            let pid = self.child.id() as i32;
            // Negative pid signals the process group created in `spawn`.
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

pub fn log_path() -> PathBuf {
    std::env::temp_dir().join(LOG_FILE)
}

pub(crate) fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()?
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor, patch))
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

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Newest-first nvm Node bin directories.
fn nvm_bin_dirs() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) else {
        return Vec::new();
    };

    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("bin"))
        .collect();

    dirs.sort_by_key(|path| {
        let name = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        std::cmp::Reverse(parse_version(name).unwrap_or((0, 0, 0)))
    });

    dirs
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = nvm_bin_dirs();

    if let Some(home) = home_dir() {
        for rel in [
            ".local/share/fnm/aliases/default/bin",
            ".fnm/aliases/default/bin",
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
    }

    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }

    for absolute in ["/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(absolute));
    }

    let mut seen = HashSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    dirs
}

fn find_tool(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Asks npm where global binaries live, covering installs our static list misses.
fn npm_global_bin(dirs: &[PathBuf]) -> Option<PathBuf> {
    let npm = find_tool(dirs, "npm")?;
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

/// Honour an explicit `DSH_BIN` override, refusing one that is not executable.
fn dsh_override() -> Result<Option<PathBuf>, String> {
    let Ok(custom) = std::env::var("DSH_BIN") else {
        return Ok(None);
    };
    let custom = custom.trim();
    if custom.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(custom);
    if is_executable(&path) {
        Ok(Some(path))
    } else {
        Err(format!(
            "DSH_BIN does not point to an executable file: {custom}"
        ))
    }
}

/// Resolves `node`, `dsh`, and `npx` even when launched from a desktop entry
/// whose PATH omits version managers.
pub fn resolve_environment() -> Result<Environment, String> {
    let mut dirs = candidate_dirs();

    if let Some(bin_dir) = npm_global_bin(&dirs) {
        if !dirs.contains(&bin_dir) {
            dirs.insert(0, bin_dir);
        }
    }

    let dsh = match dsh_override()? {
        Some(path) => Some(path),
        None => find_tool(&dirs, "dsh"),
    };

    let path = std::env::join_paths(&dirs)
        .unwrap_or_else(|_| OsString::from("/usr/local/bin:/usr/bin:/bin"));

    Ok(Environment {
        path,
        node: find_tool(&dirs, "node"),
        dsh,
        npx: find_tool(&dirs, "npx"),
    })
}

/// Uses `DSH_WEB_PORT` when set, otherwise asks the kernel for a free port.
pub fn pick_port() -> Result<u16, String> {
    if let Ok(raw) = std::env::var("DSH_WEB_PORT") {
        let raw = raw.trim();
        if !raw.is_empty() {
            let port: u16 = raw
                .parse()
                .map_err(|_| format!("DSH_WEB_PORT is not a valid port: {raw}"))?;
            if port < 1024 {
                return Err("DSH_WEB_PORT must be 1024 or higher.".to_string());
            }
            return Ok(port);
        }
    }

    let listener = std::net::TcpListener::bind((LOOPBACK_HOST, 0))
        .map_err(|err| format!("Could not allocate a loopback port: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("Could not read the allocated port: {err}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Finds the token URL `dsh web` prints at startup, e.g.
/// `dsh web: http://127.0.0.1:49152/?token=…`.
fn extract_url(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|word| word.starts_with("http://") && word.contains("token="))
        .map(|word| word.trim_end_matches(['.', ',']).to_string())
}

/// Forwards one child stream to the log file line by line, watching for the
/// printed token URL. The thread ends when the child closes the stream.
fn forward_output<R: Read + Send + 'static>(
    stream: R,
    printed_url: Arc<Mutex<Option<String>>>,
) {
    std::thread::spawn(move || {
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path())
            .ok();
        let reader = BufReader::new(stream);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if let Some(url) = extract_url(&line) {
                *printed_url.lock().unwrap_or_else(|err| err.into_inner()) = Some(url);
            }
            if let Some(file) = log.as_mut() {
                let _ = writeln!(file, "{line}");
                let _ = file.flush();
            }
        }
    });
}

fn base_command(env: &Environment) -> Result<Command, String> {
    let patch = write_link_patch()?;

    if let Some(dsh) = &env.dsh {
        let mut command = Command::new(dsh);
        command
            .args(["--profile", "web", "--patch"])
            .arg(&patch);
        return Ok(command);
    }

    if let Some(npx) = &env.npx {
        let mut command = Command::new(npx);
        command
            .args(["-y", "@deepseek-ai/dsh", "--profile", "web", "--patch"])
            .arg(&patch);
        return Ok(command);
    }

    Err("Could not find the `dsh` executable. Install it with \
         `bun add -g @deepseek-ai/dsh` or `npm install -g @deepseek-ai/dsh`, \
         or set DSH_BIN to its full path."
        .to_string())
}

/// Spawns `dsh --profile web --patch <link patch> --host 127.0.0.1 --no-open
/// --port <port>` (or the npx fallback) in its own process group so the whole
/// tree can be signalled later.
pub fn spawn(env: &Environment, port: u16) -> Result<Harness, String> {
    let mut command = base_command(env)?;
    command
        .arg("--host")
        .arg(LOOPBACK_HOST)
        .arg("--no-open")
        .arg("--port")
        .arg(port.to_string())
        .env("PATH", &env.path)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = command
        .spawn()
        .map_err(|err| format!("Failed to launch DeepSeek Harness: {err}"))?;

    // Pump both streams to the log so the printed token URL can be captured
    // instead of lost in a file the child writes to directly.
    let printed_url = Arc::new(Mutex::new(None));
    if let Some(stdout) = child.stdout.take() {
        forward_output(stdout, printed_url.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        forward_output(stderr, printed_url.clone());
    }

    Ok(Harness {
        child,
        port,
        printed_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver() {
        assert_eq!(parse_version("v22.19.0"), Some((22, 19, 0)));
        assert_eq!(parse_version("24.12.0"), Some((24, 12, 0)));
        assert_eq!(parse_version("22.19.0-rc.1"), Some((22, 19, 0)));
        assert_eq!(parse_version("garbage"), None);
    }

    #[test]
    fn extracts_printed_token_url() {
        assert_eq!(
            extract_url("dsh web: http://127.0.0.1:49152/?token=AbC123"),
            Some("http://127.0.0.1:49152/?token=AbC123".to_string())
        );
        assert_eq!(extract_url("no url here"), None);
        assert_eq!(extract_url("http://127.0.0.1:49152/"), None);
    }

    #[test]
    fn picks_a_bindable_port() {
        let port = pick_port().expect("port");
        assert!(port > 0);
        assert!(std::net::TcpListener::bind((LOOPBACK_HOST, port)).is_ok());
    }
}
