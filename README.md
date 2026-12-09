# Deepseek Harness — Linux Desktop Shell

[![build](https://github.com/borngreat-ikwutah/deepseek-wrapper/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/borngreat-ikwutah/deepseek-wrapper/actions/workflows/build.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey)
![GitHub stars](https://img.shields.io/github/stars/borngreat-ikwutah/deepseek-wrapper?style=social)
![GitHub downloads](https://img.shields.io/github/downloads/borngreat-ikwutah/deepseek-wrapper/total)

A lightweight, cross-distro Linux desktop wrapper for **DeepSeek Harness**
(`@deepseek-ai/dsh`), built with **Tauri v2** and **Rust**.

It launches `dsh web` on a **loopback-only** port, renders the local harness UI
inside a native **WebKitGTK** window (no bundled Chromium), and guarantees the
server process tree is terminated when the app exits. Ships as `.deb`, `.rpm`,
and `.AppImage`.

## Download

Prebuilt packages are produced by CI for every push to `main`:

- **Releases** (tagged): <https://github.com/borngreat-ikwutah/deepseek-wrapper/releases>
- **Latest CI artifacts**: open the latest
  [build run](https://github.com/borngreat-ikwutah/deepseek-wrapper/actions/workflows/build.yml),
  then download `deepseek-harness-linux-<sha>`.

```bash
# Debian / Ubuntu / Zorin / Mint
sudo dpkg -i deepseek-harness_*_amd64.deb
sudo apt-get install -f

# Fedora / RHEL / openSUSE
sudo dnf install ./deepseek-harness-*.x86_64.rpm

# Any distro (portable, no install)
chmod +x deepseek-harness_*_amd64.AppImage
./deepseek-harness_*_amd64.AppImage
```

The `.AppImage` is larger (~84 MB) because it bundles the GTK/WebKit runtime so
it can run across distributions.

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

- Chat links open in the desktop browser. The wrapper applies a small profile
  overlay that sets the harness link destination to `new-tab`, then hands any
  navigation outside loopback to `xdg-open` (or `gio open`). Set
  `DSH_LINK_OPENING=sidebar` to keep links in the harness's own browser panel.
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

- **DeepSeek Harness CLI** on `PATH` (or set `DSH_BIN`):

  ```bash
  npm install -g @deepseek-ai/dsh
  # verify: dsh --version
  ```

- **Rust** (1.77+) and **Node.js/npm** (to run the Tauri CLI and to host `dsh`).
- Linux build libraries (Debian/Ubuntu/Zorin):

  ```bash
  sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
      libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev \
      patchelf libfuse2
  ```

  Fedora/RHEL:

  ```bash
  sudo dnf install webkit2gtk4.1-devel openssl-devel libappindicator-gtk3-devel \
      librsvg2-devel patchelf
  ```

## Configuration

| Variable           | Default        | Purpose                                                        |
| ------------------ | -------------- | -------------------------------------------------------------- |
| `DSH_BIN`          | auto (`dsh`)   | Full path to the `dsh` executable.                             |
| `DSH_WEB_PORT`     | auto (free)    | Pin a specific loopback port (must be >= 1024).                |
| `DSH_LINK_OPENING` | `new-tab`      | `new-tab` sends chat links to the system browser; `sidebar` keeps the harness's in-app browser. |

Server output is appended to `/tmp/deepseek-harness.log`.

## Build from source

```bash
npm install
npm run build
```

Artifacts land in `src-tauri/target/release/bundle/`:

```
bundle/deb/deepseek-harness_<version>_amd64.deb
bundle/rpm/deepseek-harness-<version>-1.x86_64.rpm
bundle/appimage/deepseek-harness_<version>_amd64.AppImage
```

For live development:

```bash
npm run dev
```

## Tests

```bash
npm test        # unit tests: readiness probe, loopback enforcement
npm run smoke   # end-to-end with a mock dsh (needs a display)
```

`npm run smoke` uses `scripts/mock-dsh.sh` to serve a page and spawn a
grandchild, then asserts the server tree is fully reaped when the app exits.
Under CI or on a headless box run it with `xvfb-run -a npm run smoke`.

## CI

`.github/workflows/build.yml` builds all three bundles on Ubuntu 22.04 (older
glibc for wider compatibility), runs the Rust tests, and uploads the packages as
workflow artifacts. Pushing a `v*` tag also publishes them to a GitHub Release.

## Security notes

- The harness binds to `127.0.0.1` only; there is no network-facing listener.
- The wrapper does not proxy, intercept, or persist harness traffic.
- The Tauri webview navigates to the local server once; IPC is not exposed to
  the harness page.

## License

MIT — see [LICENSE](LICENSE).
