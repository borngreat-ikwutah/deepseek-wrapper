use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    stream: bool,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
}

#[derive(Deserialize)]
struct ChoiceMessage {
    content: Option<String>,
}

/// Reads the Deepseek endpoint config from environment variables.
///
/// - `DEEPSEEK_API_KEY` (required)
/// - `DEEPSEEK_BASE_URL` (optional, defaults to https://api.deepseek.com)
/// - `DEEPSEEK_MODEL`    (optional, defaults to deepseek-chat)
fn config() -> Result<(String, String, String), String> {
    let api_key = std::env::var("DEEPSEEK_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            "DEEPSEEK_API_KEY is not set. Export it (and optionally DEEPSEEK_BASE_URL, \
             DEEPSEEK_MODEL) before launching the app."
                .to_string()
        })?;

    let base_url = std::env::var("DEEPSEEK_BASE_URL")
        .unwrap_or_else(|_| "https://api.deepseek.com".to_string())
        .trim_end_matches('/')
        .to_string();

    let model = std::env::var("DEEPSEEK_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "deepseek-chat".to_string());

    Ok((api_key, base_url, model))
}

/// Sends a prompt to an OpenAI-compatible Deepseek endpoint and returns the reply.
#[tauri::command]
async fn send_prompt(prompt: String) -> Result<String, String> {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("Prompt is empty.".to_string());
    }

    let (api_key, base_url, model) = config()?;
    let url = format!("{base_url}/chat/completions");

    let body = ChatRequest {
        model: &model,
        messages: vec![Message {
            role: "user",
            content: &prompt,
        }],
        stream: false,
    };

    let response = reqwest::Client::new()
        .post(&url)
        .bearer_auth(&api_key)
        .json(&body)
        .send()
        .await
        .map_err(|err| format!("Failed to reach {url}: {err}"))?;

    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|err| format!("Failed to read response: {err}"))?;

    if !status.is_success() {
        return Err(format!("Deepseek API error ({status}): {text}"));
    }

    let parsed: ChatResponse = serde_json::from_str(&text)
        .map_err(|err| format!("Unexpected response from Deepseek: {err}"))?;

    parsed
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
        .filter(|content| !content.trim().is_empty())
        .ok_or_else(|| "Deepseek returned an empty response.".to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![send_prompt])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
