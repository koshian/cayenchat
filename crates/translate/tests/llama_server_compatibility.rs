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
    use cayenchat_translate::{CancelToken, Language, Request, openai::OpenAiBackend};

    let base_url = std::env::var("CAYENCHAT_LLAMA_SERVER_URL")
        .expect("set CAYENCHAT_LLAMA_SERVER_URL to the llama-server base URL");
    let translation = Request {
        text: "Hello, how are you?".into(),
        source: None,
        target: Some(Language::Japanese),
        model: None,
    };
    let backend = OpenAiBackend::new(base_url, "plamo-translate", None);
    let translation = backend
        .translate(&translation, &CancelToken::new())
        .expect("llama-server translation");
    assert!(!translation.trim().is_empty());
    assert!(
        translation
            .chars()
            .any(|ch| ('\u{3040}'..='\u{30ff}').contains(&ch)),
        "expected Japanese output, got {translation:?}"
    );
}
