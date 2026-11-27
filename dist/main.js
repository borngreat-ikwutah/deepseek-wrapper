const { invoke } = window.__TAURI__.core;

const statusEl = document.getElementById("status");
const spinner = document.getElementById("spinner");
const errorBox = document.getElementById("error");
const errorText = document.getElementById("error-text");
const retryBtn = document.getElementById("retry");
const quitBtn = document.getElementById("quit");
const hint = document.querySelector(".splash__hint");

function showError(message) {
  spinner.hidden = true;
  statusEl.hidden = true;
  hint.hidden = true;
  errorText.textContent = message;
  errorBox.hidden = false;
}

async function boot(restart) {
  errorBox.hidden = true;
  statusEl.hidden = false;
  spinner.hidden = false;
  hint.hidden = false;
  statusEl.textContent = restart ? "Restarting local server…" : "Starting local server…";

  try {
    // Resolves only once the loopback server is ready. The Rust side then
    // navigates this window to the harness UI, so this page is replaced.
    await invoke(restart ? "restart_harness" : "start_harness");
    statusEl.textContent = "Loading interface…";
  } catch (err) {
    showError(typeof err === "string" ? err : JSON.stringify(err));
  }
}

retryBtn.addEventListener("click", () => boot(true));
quitBtn.addEventListener("click", () => invoke("quit_app"));

boot(false);
