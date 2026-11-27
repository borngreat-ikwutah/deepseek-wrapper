# Deepseek Harness — Linux Desktop Shell

A lightweight, cross-distro Linux desktop wrapper for **DeepSeek Harness**
(`@deepseek-ai/dsh`), built with **Tauri v2** and **Rust**.

It launches `dsh web` on a **loopback-only** port, renders the local harness UI
inside a native **WebKitGTK** window (no bundled Chromium), and guarantees the
server process tree is terminated when the app exits. Packages ship as `.deb`,
`.rpm`, and `.AppImage`.

## How it works

```
┌─────────────────────────────┐
│ Tauri window (WebKitGTK)    │
│  http://127.0.0.1:<port>    │  ← renders the harness UI
└──────────────▲──────────────┘
               │ navigates once ready
┌──────────────┴──────────────┐
│ Rust shell (src-tauri)      │
│  • picks a free loopback port│
│  • spawns `dsh web --host 127.0.0.1 --port N`
│  • polls until ready (45s)   │
│  • kills the whole process group on exit
└──────────────┬──────────────┘
               │ child process (own process group)
        `dsh web` ── writes logs to /tmp/deepseek-harness.log
```

- Bind address is hard-coded to `127.0.0.1`; the UI is never exposed on the LAN.
- After startup the wrapper verifies the listening socket via `/proc/net/tcp{,6}`
  and refuses to continue if `dsh` bound to a wildcard/LAN address.
- If the server dies unexpectedly, it is relaunched automatically (up to 5 times)
  and the window is pointed at the new port.
- The server runs in its own process group, so `SIGTERM`/`SIGKILL` reach any
  children `dsh` spawns.
- Cleanup runs on window close, app exit, and on `SIGINT`/`SIGTERM`/`SIGHUP`.
- When launched from a desktop entry, `dsh` is located even if the GUI PATH lacks
  npm/nvm directories: the wrapper also probes `~/.npm-global/bin`,
  `~/.local/bin`, `~/.nvm/versions/node/*/bin`, Volta, pnpm, asdf, `/usr/local/bin`,
  and finally `npm prefix -g`.

## Requirements

- **DeepSeek Harness CLI** on `PATH`:

  ```bash
  npm install -g @deepseek-ai/dsh
  # verify: dsh --version
  ```

- **Rust** (1.77+) and **Node.js/npm** (only to run the Tauri CLI and to host `dsh`).
- Linux build libraries (Debian/Ubuntu/Zorin):

  ```bash
  sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
      libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev \
      patchelf
  ```

  Fedora/RHEL:

  ```bash
  sudo dnf install webkit2gtk4.1-devel openssl-devel libappindicator-gtk3-devel \
      librsvg2-devel patchelf
  ```

## Tests

```bash
npm test        # unit tests: readiness probe, loopback enforcement
npm run smoke   # end-to-end with a mock dsh (needs a display)
```

`npm run smoke` uses `scripts/mock-dsh.sh` to serve a page and spawn a
grandchild, then asserts the server tree is fully reaped when the app exits.
Under CI run it with `xvfb-run -a npm run smoke`.

## Configuration

| Variable       | Default        | Purpose                                             |
| -------------- | -------------- | --------------------------------------------------- |
| `DSH_BIN`      | auto (`dsh`)   | Full path to the `dsh` executable.                  |
| `DSH_WEB_PORT` | auto (free)    | Pin a specific loopback port (must be >= 1024).     |

Server output is appended to `/tmp/deepseek-harness.log`.

## Develop

```bash
npm install
npm run dev
```

## Build packages

```bash
npm run build
```

Artifacts land in `src-tauri/target/release/bundle/`:

```
bundle/deb/*.deb
bundle/rpm/*.rpm
bundle/appimage/*.AppImage
```

Install:

```bash
# Debian / Ubuntu / Zorin / Mint
sudo dpkg -i src-tauri/target/release/bundle/deb/*.deb
sudo apt-get install -f

# Fedora / RHEL / openSUSE
sudo dnf install src-tauri/target/release/bundle/rpm/*.rpm

# Any distro (portable, no install)
chmod +x src-tauri/target/release/bundle/appimage/*.AppImage
./src-tauri/target/release/bundle/appimage/*.AppImage
```

The `.deb`/`.rpm` packages list `nodejs` as a *recommendation* (soft dependency)
because `dsh` itself is distributed via npm. If you prefer a hard dependency,
add it under `bundle.linux.deb.depends` in `src-tauri/tauri.conf.json`.

## Security notes

- The harness binds to `127.0.0.1` only; there is no network-facing listener.
- The wrapper does not proxy, intercept, or persist harness traffic.
- The Tauri webview navigates to the local server once; IPC is not exposed to
  the harness page.

## License

MIT (see `LICENSE`).
