# Deepseek Harness — Desktop Wrapper

A lightweight desktop app around the Deepseek chat API, built with
[Tauri v2](https://tauri.app). Tauri uses the operating system's native webview
(WebKitGTK on Linux) instead of bundling Chromium, so the app stays small and
ships as native **`.deb`** and **`.rpm`** packages.

## How it works

- Frontend: plain HTML/CSS/JS in `src/` (no bundler, no build step).
- Backend: Rust in `src-tauri/`. The `send_prompt` command calls an
  OpenAI-compatible `/chat/completions` endpoint and returns the reply.
- The API key never reaches the frontend; it stays in the Rust process.

## Requirements

- Rust (1.77+) and Cargo
- Node.js + npm (only to run the Tauri CLI)
- Build libraries for WebKitGTK. On Debian/Ubuntu/Zorin:

  ```bash
  sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
      libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
  ```

  For `.rpm` output you also need an RPM toolchain/host that Tauri's bundler can
  target (see below).

## Configuration

The backend reads these environment variables at runtime:

| Variable            | Required | Default                   |
| ------------------- | -------- | ------------------------- |
| `DEEPSEEK_API_KEY`  | yes      | —                         |
| `DEEPSEEK_BASE_URL` | no       | `https://api.deepseek.com` |
| `DEEPSEEK_MODEL`    | no       | `deepseek-chat`           |

See `.env.example`. Because the app is launched from a desktop launcher, export
the variables in the environment that launches it, e.g.

```bash
DEEPSEEK_API_KEY=sk-... ./deepseek-wrapper
```

## Develop

```bash
npm install
npm run dev        # opens the app with hot reload
```

## Build packages

```bash
npm run build
```

Artifacts:

- `src-tauri/target/release/bundle/deb/*.deb`
- `src-tauri/target/release/bundle/rpm/*.rpm`

Install them:

```bash
# Debian / Ubuntu / Zorin
sudo dpkg -i src-tauri/target/release/bundle/deb/*.deb
sudo apt-get install -f      # resolve missing deps if needed

# Fedora / RHEL / openSUSE
sudo rpm -i src-tauri/target/release/bundle/rpm/*.rpm
# or: sudo dnf install ./path/to/file.rpm
```

The binary itself is `src-tauri/target/release/deepseek-wrapper`.
