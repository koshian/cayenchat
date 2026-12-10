// SPDX-License-Identifier: MPL-2.0
//! Checks the OpenAI-compatible API contract against a running llama-server.
//!
//! Start llama-server with the PLaMo 3 Translate GGUF, then run:
//!
//! ```text
//! CAYENCHAT_LLAMA_SERVER_URL=http://127.0.0.1:18931 \
//!   cargo test -p cayenchat-translate --test llama_server_compatibility \
//!   -- --ignored --nocapture
//! ```

#[test]
#[ignore = "requires a running llama-server with PLaMo 3 Translate"]
fn openai_chat_completion_translates_with_the_model_chat_template() {
    use cayenchat_translate::prompt::{self, Segment};
    use cayenchat_translate::{Language, Request};

    let base_url = std::env::var("CAYENCHAT_LLAMA_SERVER_URL")
        .expect("set CAYENCHAT_LLAMA_SERVER_URL to the llama-server base URL");
    let translation = Request {
        text: "Hello, how are you?".into(),
        source: None,
        target: Some(Language::Japanese),
        model: None,
    };
    let prompt: String = prompt::segments(&translation)
        .expect("built-in prompt")
        .into_iter()
        .map(|segment| match segment {
            Segment::Special(special) => special.as_str(),
            Segment::Text(text) => text,
        })
        .collect();
    let request = serde_json::json!({
        "model": "plamo-translate",
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 768,
        "temperature": 0,
        "top_k": 1,
        "top_p": 1,
        "repeat_penalty": 1,
        "stop": ["<|plamo:tag|>"]
    });
    let response = ureq::post(format!(
        "{}/v1/chat/completions",
        base_url.trim_end_matches('/')
    ))
    .header("Content-Type", "application/json")
    .send(request.to_string())
    .expect("llama-server chat completion request");
    let body = response
        .into_body()
        .read_to_string()
        .expect("llama-server response body");
    let response: serde_json::Value = serde_json::from_str(&body).expect("JSON response");

    let choice = &response["choices"][0];
    assert_eq!(choice["message"]["role"], "assistant");
    assert_eq!(choice["finish_reason"], "stop");
    let translation = choice["message"]["content"]
        .as_str()
        .expect("assistant content is a string");
    assert!(!translation.trim().is_empty());
    assert!(
        translation
            .chars()
            .any(|ch| ('\u{3040}'..='\u{30ff}').contains(&ch)),
        "expected Japanese output, got {translation:?}"
    );
}
