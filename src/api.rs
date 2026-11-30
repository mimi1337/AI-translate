use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct GeminiRequest<'a> {
    system_instruction: SystemInstruction<'a>,
    contents: Vec<Content<'a>>,
    #[serde(rename = "generationConfig")]
    generation_config: GenerationConfig,
}

#[derive(Serialize)]
struct SystemInstruction<'a> {
    parts: Vec<Part<'a>>,
}

#[derive(Serialize)]
struct Content<'a> {
    role: &'a str,
    parts: Vec<Part<'a>>,
}

#[derive(Serialize, Clone)]
struct Part<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(rename = "inlineData", skip_serializing_if = "Option::is_none")]
    inline_data: Option<InlineData<'a>>,
}

#[derive(Serialize, Clone)]
struct InlineData<'a> {
    #[serde(rename = "mimeType")]
    mime_type: &'a str,
    data: &'a str,
}

fn text_part(text: &str) -> Part<'_> {
    Part {
        text: Some(text),
        inline_data: None,
    }
}

#[derive(Serialize)]
struct GenerationConfig {
    temperature: f32,
    #[serde(rename = "maxOutputTokens")]
    max_output_tokens: u32,
    #[serde(rename = "thinkingConfig", skip_serializing_if = "Option::is_none")]
    thinking_config: Option<ThinkingConfig>,
}

#[derive(Serialize)]
struct ThinkingConfig {
    #[serde(rename = "thinkingBudget")]
    thinking_budget: i32,
}

#[derive(Deserialize)]
struct GeminiResponse {
    candidates: Option<Vec<Candidate>>,
    error: Option<GeminiError>,
}

#[derive(Deserialize)]
struct Candidate {
    content: Option<ResponseContent>,
}

#[derive(Deserialize)]
struct ResponseContent {
    parts: Option<Vec<ResponsePart>>,
}

#[derive(Deserialize)]
struct ResponsePart {
    text: Option<String>,
}

#[derive(Deserialize)]
struct GeminiError {
    message: Option<String>,
}

/// A candidate endpoint. `thinking` means the model accepts
/// generationConfig.thinkingConfig; gemini-3.5-flash-lite rejects it with 400,
/// so sending it there used to waste a whole round trip on every call.
#[derive(Clone, Copy)]
struct Model {
    name: &'static str,
    thinking: bool,
}

/// Probed live on 2026-11-20 with user API key:
/// gemini-3-flash-preview with thinkingBudget=0 is the fastest and most reliable (1.3-1.6 s).
/// Fallbacks: gemini-flash-lite-latest (thinking=false, ~1.4 s) and gemini-3.1-flash-lite-preview.
const TEXT_MODELS: [Model; 3] = [
    Model { name: "gemini-3-flash-preview", thinking: true },
    Model { name: "gemini-flash-lite-latest", thinking: false },
    Model { name: "gemini-3.1-flash-lite-preview", thinking: true },
];

/// Vision probes: gemini-3-flash-preview 1.55 s on 2026-11-20.
const VISION_MODELS: [Model; 3] = [
    Model { name: "gemini-3-flash-preview", thinking: true },
    Model { name: "gemini-flash-lite-latest", thinking: false },
    Model { name: "gemini-3.1-flash-lite-preview", thinking: true },
];

static LAST_TEXT_MODEL: AtomicUsize = AtomicUsize::new(0);
static LAST_VISION_MODEL: AtomicUsize = AtomicUsize::new(0);

/// Failed attempts carry the HTTP status when there is one. A 400 on the
/// first try means "thinkingConfig unsupported" -> retry without it; a 400
/// after that is fatal. 404/408/429/5xx and transport failures fall through
/// to the next model.
struct AttemptError {
    status: Option<u16>,
    message: String,
}

fn is_retryable(err: &AttemptError) -> bool {
    match err.status {
        None => true,
        Some(code) => matches!(code, 404 | 408 | 429) || code >= 500,
    }
}

/// Kept alive for the whole process so TLS sessions and connections are
/// reused between hotkey presses instead of a fresh handshake every call.
fn client_slot() -> &'static Mutex<Option<reqwest::blocking::Client>> {
    static SLOT: OnceLock<Mutex<Option<reqwest::blocking::Client>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    let mut slot = client_slot().lock().unwrap();
    if slot.is_none() {
        let client = reqwest::blocking::Client::builder()
            // 5 s timeout: fast fallback if a model endpoint is stalled or overloaded.
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(2))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Some(Duration::from_secs(180)))
            .pool_max_idle_per_host(2)
            .build()
            .map_err(|e| format!("Client build error: {}", e))?;
        *slot = Some(client);
    }
    Ok(slot.as_ref().unwrap().clone())
}

fn reset_client() {
    if let Ok(mut slot) = client_slot().lock() {
        *slot = None;
    }
}

/// Pings the API host IMMEDIATELY at startup, then every 45 seconds. A cold
/// DNS+TLS+TCP handshake used to add 1-1.5 s to the very first hotkey press.
/// The GET /models/{name} endpoint returns metadata only: it costs no
/// generateContent quota but warms the exact pooled connection the POST uses.
pub fn spawn_keepalive(api_key: String) {
    let key = api_key.trim().to_string();
    if key.is_empty() {
        return;
    }
    std::thread::spawn(move || loop {
        if let Ok(client) = http_client() {
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{}?key={}",
                TEXT_MODELS[0].name, key
            );
            let t0 = Instant::now();
            let _ = client.get(&url).send();
            crate::input::debug_log(&format!(
                "keepalive ping {}ms",
                t0.elapsed().as_millis()
            ));
        }
        std::thread::sleep(Duration::from_secs(25));
    });
}

// ---------------------------------------------------------------------------
// Small LRU for repeated Alt+E messages. Same message + same style/language
// returns without a network call. Disabled with AI_TRANSLATE_NO_CACHE=1.
// ---------------------------------------------------------------------------

const CACHE_LIMIT: usize = 64;

fn text_cache() -> &'static Mutex<VecDeque<(String, String, String)>> {
    static CACHE: OnceLock<Mutex<VecDeque<(String, String, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn cache_enabled() -> bool {
    std::env::var_os("AI_TRANSLATE_NO_CACHE").is_none()
}

fn cache_lookup(prompt: &str, text: &str) -> Option<String> {
    let mut cache = text_cache().lock().unwrap();
    let pos = cache
        .iter()
        .position(|(p, t, _)| p == prompt && t == text)?;
    let entry = cache.remove(pos)?;
    let result = entry.2.clone();
    cache.push_back(entry);
    Some(result)
}

fn cache_store(prompt: &str, text: &str, result: &str) {
    let mut cache = text_cache().lock().unwrap();
    cache.retain(|(p, t, _)| !(p == prompt && t == text));
    cache.push_back((prompt.to_string(), text.to_string(), result.to_string()));
    while cache.len() > CACHE_LIMIT {
        cache.pop_front();
    }
}

fn is_zoomer_en(prompt: &str) -> bool {
    prompt.contains("You translate Russian casual speech into Gen Z English")
}

/// Whole Cyrillic word match, so "бросил" does not count as "бро".
fn contains_cyrillic_word(source: &str, word: &str) -> bool {
    source
        .split(|c: char| !c.is_alphabetic())
        .any(|w| w.to_lowercase() == word)
}

fn has_bro_address(source: &str) -> bool {
    ["брат", "братан", "бро", "братишка"]
        .iter()
        .any(|w| contains_cyrillic_word(source, w))
}

fn flush_address_word(out: &mut String, word: &mut String) {
    if word.is_empty() {
        return;
    }
    let lower = word.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "bestie" | "fam" | "dude" | "mate" | "buddy" | "pal"
    ) {
        let capitalized = word
            .chars()
            .next()
            .map(|c| c.is_uppercase())
            .unwrap_or(false);
        out.push_str(if capitalized { "Bro" } else { "bro" });
    } else {
        out.push_str(word);
    }
    word.clear();
}

fn replace_bad_address_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            word.push(ch);
        } else {
            flush_address_word(&mut out, &mut word);
            out.push(ch);
        }
    }
    flush_address_word(&mut out, &mut word);
    out
}

/// Deterministic safety net on top of the prompt rule. gemini-3.5-flash-lite
/// still answered "bestie" for "брат" on some runs despite the glossary.
/// Applies only to the English Gen-Z style and only when the source actually
/// contains an address word, so "bestie" stays valid for "подруга".
fn enforce_zoomer_address(system_prompt: &str, source: &str, translated: &str) -> String {
    if !is_zoomer_en(system_prompt) || !has_bro_address(source) {
        return translated.to_string();
    }
    let mut out = replace_bad_address_words(translated);
    let src = source.trim().to_lowercase();
    let standalone = matches!(
        src.as_str(),
        "брат" | "братан" | "бро" | "братишка"
    );
    if standalone && out.eq_ignore_ascii_case("bro") {
        out = "Bro".to_string();
    }
    if out != translated {
        crate::input::debug_log(&format!(
            "api address fix {:?} -> {:?}",
            translated, out
        ));
    }
    out
}

/// Calls Gemini and returns the cleaned text.
pub fn call_gemini(api_key: &str, system_prompt: &str, user_text: &str) -> Result<String, String> {
    if cache_enabled() {
        if let Some(hit) = cache_lookup(system_prompt, user_text) {
            crate::input::debug_log("api cache hit");
            return Ok(enforce_zoomer_address(system_prompt, user_text, &hit));
        }
    }

    let result = call_model(
        api_key,
        system_prompt,
        vec![text_part(user_text)],
        0.3,
        &TEXT_MODELS,
        &LAST_TEXT_MODEL,
        max_tokens_for_text(user_text),
    );

    match result {
        Ok(text) => {
            let fixed = enforce_zoomer_address(system_prompt, user_text, &text);
            if cache_enabled() {
                cache_store(system_prompt, user_text, &fixed);
            }
            Ok(fixed)
        }
        Err(e) => Err(e),
    }
}

/// Short messages do not need a 2048-token ceiling. Generation stops at the
/// natural end anyway, so a tight cap mainly stops the model from rambling.
/// The ceiling scales with the input because a long paragraph is exactly the
/// case where a hard 768 truncated the translation mid-sentence.
fn max_tokens_for_text(text: &str) -> u32 {
    (text.chars().count() / 2 + 64).clamp(128, 2048) as u32
}

/// Screenshot pipeline: the model reads the text off the image and translates
/// it. JPEG bytes go in as inlineData; no OCR runs locally.
pub fn call_gemini_vision(
    api_key: &str,
    system_prompt: &str,
    image: &[u8],
) -> Result<String, String> {
    let image_b64 = base64_encode(image);
    call_model(
        api_key,
        system_prompt,
        vec![
            text_part("Translate the text in this screenshot."),
            Part {
                text: None,
                inline_data: Some(InlineData {
                    mime_type: "image/jpeg",
                    data: &image_b64,
                }),
            },
        ],
        0.2,
        &VISION_MODELS,
        &LAST_VISION_MODEL,
        2048,
    )
}

/// UI-facing short form of a transport error. The raw reqwest text is a wall
/// of URL noise the user cannot act on, so the card shows one clear line.
pub fn friendly_error(raw: &str) -> String {
    if raw.contains("timeout=true") {
        return "сервер не ответил — попробуй ещё раз".to_string();
    }
    if raw.contains("connect=true") {
        return "нет соединения с сервером — проверь интернет".to_string();
    }
    let short: String = raw.chars().take(160).collect();
    if short.len() < raw.len() {
        format!("{}…", short.trim_end())
    } else {
        short
    }
}

fn model_order(models: &[Model], sticky: &AtomicUsize) -> Vec<usize> {
    let start = sticky.load(Ordering::SeqCst).min(models.len().saturating_sub(1));
    (start..models.len()).chain(0..start).collect()
}

fn build_body<'a>(
    system_prompt: &'a str,
    parts: &[Part<'a>],
    temperature: f32,
    max_tokens: u32,
    thinking: bool,
) -> Result<Vec<u8>, String> {
    let payload = GeminiRequest {
        system_instruction: SystemInstruction {
            parts: vec![text_part(system_prompt)],
        },
        contents: vec![Content {
            role: "user",
            parts: parts.to_vec(),
        }],
        generation_config: GenerationConfig {
            temperature,
            max_output_tokens: max_tokens,
            thinking_config: if thinking {
                Some(ThinkingConfig { thinking_budget: 0 })
            } else {
                None
            },
        },
    };
    serde_json::to_vec(&payload).map_err(|e| format!("JSON encode error: {}", e))
}

fn call_model(
    api_key: &str,
    system_prompt: &str,
    parts: Vec<Part<'_>>,
    temperature: f32,
    models: &[Model],
    sticky: &AtomicUsize,
    max_tokens: u32,
) -> Result<String, String> {
    let key = api_key.trim();
    if key.is_empty() || key == "YOUR_GEMINI_API_KEY" {
        return Err("API key is not configured".to_string());
    }

    let client = http_client()?;
    let order = model_order(models, sticky);
    let mut last_error = String::from("Gemini request failed");

    for &idx in &order {
        let model = models[idx];
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent?key={}",
            model.name, key
        );
        let mut thinking = model.thinking;

        loop {
            let t0 = Instant::now();
            let body = build_body(system_prompt, &parts, temperature, max_tokens, thinking)?;
            let result = request_once(client.clone(), &url, &body, model.name, thinking, t0);

            match result {
                Ok(text) => {
                    sticky.store(idx, Ordering::SeqCst);
                    return Ok(text);
                }
                Err(e) => {
                    if e.status == Some(400) && thinking {
                        // Model rejected thinkingConfig. Retry this model once
                        // without it instead of paying a 400 on every call.
                        thinking = false;
                        continue;
                    }
                    let retryable = is_retryable(&e);
                    last_error = e.message;
                    if !retryable {
                        return Err(last_error);
                    }
                    break; // next model
                }
            }
        }
    }

    Err(last_error)
}

fn request_once(
    client: reqwest::blocking::Client,
    url: &str,
    body: &[u8],
    model: &str,
    thinking: bool,
    t0: Instant,
) -> Result<String, AttemptError> {
    let response = send_with_retry(client, url, body)
        .map_err(|e| AttemptError { status: None, message: e })?;

    let status = response.status();
    let http_ms = t0.elapsed().as_millis();
    if status.is_success() {
        crate::input::debug_log(&format!(
            "api model={} http_ms={} thinking_off={} ok",
            model, http_ms, thinking
        ));
        return parse_response(response)
            .map_err(|e| AttemptError { status: None, message: e });
    }

    let code = status.as_u16();
    let raw = response.text().unwrap_or_default();
    let short: String = raw.chars().take(300).collect();
    crate::input::debug_log(&format!(
        "api model={} http_ms={} thinking_off={} status={}",
        model, http_ms, thinking, status
    ));
    Err(AttemptError {
        status: Some(code),
        message: format!("Gemini {} error {}: {}", model, status, short),
    })
}

fn send_with_retry(
    client: reqwest::blocking::Client,
    url: &str,
    body: &[u8],
) -> Result<reqwest::blocking::Response, String> {
    let mut last_error = String::new();
    let mut client = client;
    for attempt in 0..2u32 {
        match client
            .post(url)
            .header("Content-Type", "application/json")
            .body(body.to_vec())
            .send()
        {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                let mut detail = format!("{}", e);
                let mut src = std::error::Error::source(&e);
                while let Some(s) = src {
                    detail.push_str(&format!(" | {}", s));
                    src = s.source();
                }
                last_error = format!(
                    "HTTP send failed (connect={} timeout={}): {}",
                    e.is_connect(),
                    e.is_timeout(),
                    detail
                );
                if attempt == 1 || e.is_timeout() {
                    return Err(last_error);
                }
                crate::input::debug_log(&format!(
                    "api retry: connect={} timeout={} ({})",
                    e.is_connect(),
                    e.is_timeout(),
                    if e.is_timeout() { "rebuilding client" } else { "same client" }
                ));
                if e.is_timeout() {
                    reset_client();
                    client = http_client().map_err(|err| err)?;
                } else if !e.is_connect() {
                    return Err(last_error);
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    Err(last_error)
}

fn parse_response(response: reqwest::blocking::Response) -> Result<String, String> {
    let parsed: GeminiResponse = response
        .json()
        .map_err(|e| format!("JSON decode error: {}", e))?;

    if let Some(err) = parsed.error {
        return Err(err.message.unwrap_or_else(|| "Unknown API error".to_string()));
    }

    let raw_text = parsed
        .candidates
        .and_then(|c| c.into_iter().next())
        .and_then(|c| c.content)
        .and_then(|c| c.parts)
        .and_then(|p| p.into_iter().next())
        .and_then(|p| p.text)
        .ok_or_else(|| "No text returned by Gemini model".to_string())?;

    Ok(clean_output(&raw_text))
}

/// Cleans markdown code blocks, quotes, and trims surrounding whitespace.
fn clean_output(input: &str) -> String {
    let mut text = input.trim();

    if text.starts_with("```") {
        if let Some(first_newline) = text.find('\n') {
            text = text[first_newline + 1..].trim();
        } else {
            text = text.trim_start_matches('`').trim();
        }

        if text.ends_with("```") {
            text = text[..text.len() - 3].trim();
        }
    }

    if (text.starts_with('"') && text.ends_with('"'))
        || (text.starts_with('\'') && text.ends_with('\''))
        || (text.starts_with('\u{00AB}') && text.ends_with('\u{00BB}'))
    {
        if let Some(stripped) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            text = stripped.trim();
        } else if let Some(stripped) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
            text = stripped.trim();
        } else if let Some(stripped) = text
            .strip_prefix('\u{00AB}')
            .and_then(|t| t.strip_suffix('\u{00BB}'))
        {
            text = stripped.trim();
        }
    }

    text.to_string()
}

/// Standard base64 (RFC 4648, with padding) for the Gemini inlineData field.
/// Hand-rolled to keep the dependency list short.
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_output() {
        assert_eq!(clean_output("  hi  "), "hi");
        assert_eq!(clean_output("```markdown\nhi\n```"), "hi");
        assert_eq!(clean_output("\"hi\""), "hi");
    }

    #[test]
    fn test_base64() {
        // RFC 4648 test vectors.
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0x89, 0x50, 0x4E, 0x47]), "iVBORw==");
    }

    #[test]
    fn test_fastest_models_first() {
        // The full system prompt made the lite model slower and rougher than
        // flash-preview; the first entry answers almost every Alt+E.
        assert_eq!(TEXT_MODELS[0].name, "gemini-3-flash-preview");
        assert!(TEXT_MODELS[0].thinking);
        assert_eq!(VISION_MODELS[0].name, "gemini-3-flash-preview");
        assert!(VISION_MODELS[0].thinking);
        assert!(TEXT_MODELS.iter().all(|m| m.name != "gemini-3.8-flash"));
    }

    #[test]
    fn test_max_tokens_for_text() {
        assert_eq!(max_tokens_for_text("привет"), 128);
        // Long selections need room; the old 768 cap cut translations
        // mid-sentence.
        assert_eq!(max_tokens_for_text(&"a".repeat(2000)), 1064);
        assert_eq!(max_tokens_for_text(&"a".repeat(20000)), 2048);
    }

    #[test]
    fn test_model_order_sticky() {
        let sticky = AtomicUsize::new(2);
        let order = model_order(&TEXT_MODELS, &sticky);
        assert_eq!(order[0], 2);
        assert_eq!(order.len(), TEXT_MODELS.len());
        assert!(order.contains(&0));
    }

    /// Live end-to-end probe (real API call). Run with:
    /// cargo test live_text_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_text_probe() {
        let key = crate::config::load_embedded().api_key;
        let prompt = crate::config::current_prompt();
        let text = "дарова, как дела? проверка скорости 2026-11-06";

        let t0 = Instant::now();
        let first = call_gemini(&key, &prompt, text).expect("first call failed");
        let first_ms = t0.elapsed().as_millis();

        let t1 = Instant::now();
        let second = call_gemini(&key, &prompt, text).expect("cached call failed");
        let cached_ms = t1.elapsed().as_millis();

        let text2 = "привет, ещё одна проверка скорости 2026-11-06";
        let t2 = Instant::now();
        let third = call_gemini(&key, &prompt, text2).expect("warm call failed");
        let warm_ms = t2.elapsed().as_millis();

        println!(
            "first_ms={} warm_ms={} cached_ms={} same={} result={:?} warm_result={:?}",
            first_ms,
            warm_ms,
            cached_ms,
            first == second,
            first,
            third
        );
    }

    #[test]
    fn test_address_word_enforcement() {
        let zoomer = crate::config::build_prompt(0, 0);
        assert_eq!(
            enforce_zoomer_address(&zoomer, "брат", "bestie"),
            "Bro"
        );
        assert_eq!(
            enforce_zoomer_address(&zoomer, "брат, как дела?", "Yo bestie, what's good?"),
            "Yo bro, what's good?"
        );
        assert_eq!(
            enforce_zoomer_address(&zoomer, "привет, брат", "yo, bestie"),
            "yo, bro"
        );
        assert_eq!(
            enforce_zoomer_address(&zoomer, "спасибо, брат", "preciate it, fam 🙏"),
            "preciate it, bro 🙏"
        );
        assert_eq!(
            enforce_zoomer_address(&zoomer, "Брат", "Bestie 💀"),
            "Bro 💀"
        );
        // Word boundary: "бросил" is not the address word "бро".
        assert_eq!(
            enforce_zoomer_address(&zoomer, "бросил", "left it bestie"),
            "left it bestie"
        );
        // Other styles must not touch a legitimate "bestie".
        assert_eq!(
            enforce_zoomer_address("Official style", "брат", "bestie"),
            "bestie"
        );
    }

    /// Live check that the glossary + safety net produce "bro", never
    /// "bestie"/"fam". Run with:
    /// cargo test live_zoomer_bro_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_zoomer_bro_probe() {
        let key = crate::config::load_embedded().api_key;
        let prompt = crate::config::current_prompt();
        for source in [
            "брат",
            "Брат",
            "братан",
            "бро",
            "брат, как дела?",
            "привет, брат",
            "спасибо, брат",
        ] {
            let out = call_gemini(&key, &prompt, source).expect("zoomer call failed");
            let lower = out.to_lowercase();
            println!("{:?} -> {:?}", source, out);
            assert!(!lower.contains("bestie"), "bestie leaked for {:?}", source);
            assert!(
                !lower
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .any(|w| w == "fam"),
                "fam leaked for {:?}",
                source
            );
            assert!(lower.contains("bro"), "no bro for {:?}", source);
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    #[test]
    fn test_cache_roundtrip() {
        cache_store("prompt-cache-test", "text-cache-test", "result-cache-test");
        assert_eq!(
            cache_lookup("prompt-cache-test", "text-cache-test"),
            Some("result-cache-test".to_string())
        );
        assert_eq!(cache_lookup("prompt-cache-test", "other"), None);
    }
}
