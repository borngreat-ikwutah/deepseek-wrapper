const { invoke } = window.__TAURI__.core;

const transcript = document.getElementById("transcript");
const form = document.getElementById("prompt-form");
const input = document.getElementById("prompt");
const sendBtn = document.getElementById("send");
const statusEl = document.getElementById("status");

function setStatus(text, state) {
  statusEl.textContent = text;
  statusEl.dataset.state = state;
}

function appendMessage(kind, text) {
  const empty = transcript.querySelector(".transcript__empty");
  if (empty) empty.remove();

  const el = document.createElement("div");
  el.className = `message message--${kind}`;
  el.textContent = text;
  transcript.appendChild(el);
  transcript.scrollTop = transcript.scrollHeight;
}

async function sendPrompt(prompt) {
  appendMessage("user", prompt);
  input.value = "";
  input.style.height = "auto";
  sendBtn.disabled = true;
  setStatus("Thinking…", "thinking");

  try {
    const reply = await invoke("send_prompt", { prompt });
    appendMessage("assistant", reply);
    setStatus("Ready", "idle");
  } catch (err) {
    appendMessage("error", String(err));
    setStatus("Error", "error");
  } finally {
    sendBtn.disabled = false;
    input.focus();
  }
}

form.addEventListener("submit", (event) => {
  event.preventDefault();
  const prompt = input.value.trim();
  if (!prompt) return;
  sendPrompt(prompt);
});

input.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    form.requestSubmit();
  }
});

// Auto-grow the textarea up to a limit.
input.addEventListener("input", () => {
  input.style.height = "auto";
  input.style.height = `${Math.min(input.scrollHeight, 200)}px`;
});

input.focus();
