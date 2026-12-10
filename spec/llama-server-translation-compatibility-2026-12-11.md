# llama-server と PLaMo Translate の互換性（2026-12-11）

Issue #1388 の実証記録。対象は、後続の外部バックエンドが実装する
OpenAI 互換 API の契約に限る。外部接続設定と UI は扱わない。

## 実証環境

- llama.cpp の `llama-server` をソースからビルドして使用した。
  リポジトリ: `ggerganov/llama.cpp`、commit
  `9aeaa889c6f6b1bb8073a4788c76b139de9229eb`（ビルド表示 `1.1.1-dev`）。
- モデル: `pfnet/plamo-3-translate-0.8b-GGUF` の
  `plamo-3-translate-0.8b-Q4_K_M.gguf`、revision
  `7de4409f84a9d70e3a5e87b81e84883d49f77b58`。
  SHA-256 は `70891ec70dc7ab4205745a38307867c2881b99239f20327927633abfe4bc9ec6`。
- サーバ設定: CPU、`--alias plamo-translate -c 2048 -np 1 -t 4 -tb 4 --temp 0 --jinja`。
  HTTP は loopback の `127.0.0.1:18931` で受けた。
- モデルロード時に llama.cpp は `special_eos_id` / `special_eot_id` /
  `special_eom_id` と EOG の構成に警告を出したが、モデルはロードでき、
  以下の要求は成功した。

## API 契約

`POST /v1/chat/completions` を使い、`messages` に通常の user message を置く。
モデル同梱の `tokenizer.chat_template` が内蔵 `prompt::segments` と同じ PFML3
プロンプトを作る:

- `source` と `target` が両方ある場合は `chat_template_kwargs.source_lang` と
  `target_lang` にそれぞれ `Language::code()` を渡す。
- `source` がなく `target` がある場合は `target_lang` だけを渡す。たとえば
  `target=ja` は入力側に言語タグを付けず、出力に `lang=ja` を付ける。
- 両方ない場合は `target_lang` を省き、テンプレートの `ja/en` 自動切替を使う。
- `source` のみは内蔵 prompt が拒否するため要求しない。

テンプレート引数を使うことで、PFML3 のタグ文字列をアプリから直接本文へ
組み立てずに済む。

`temperature: 0`, `top_k: 1`, `top_p: 1`, `repeat_penalty: 1` は内蔵エンジンの
greedy sampling に合わせる。生成上限は `max_tokens: 768`。PFML3 の次要素を表す
`<|plamo:tag|>` を `stop` に指定する。応答は OpenAI chat completion JSON の
`choices[0].message.content` から翻訳文を取り出し、`message.role` が
`assistant` であることを確認する。`finish_reason` は stop sequence で終了した
場合 `stop` になる。

実際に成功した要求:

```json
{
  "model": "plamo-translate",
  "messages": [{"role": "user", "content": "Hello, how are you?"}],
  "chat_template_kwargs": {"target_lang": "ja"},
  "max_tokens": 768,
  "temperature": 0,
  "top_k": 1,
  "top_p": 1,
  "repeat_penalty": 1,
  "stop": ["<|plamo:tag|>"]
}
```

この実行では `choices[0].message` が
`{"role":"assistant","content":"こんにちは、お元気ですか？"}`、
`finish_reason` が `stop`、トークン使用量が prompt 21 / completion 4 だった。

## 制約と安全上の条件

- ユーザー本文に `<|plamo:` で始まる予約トークンを含めない。テンプレートは本文を
  PFML3 の入力テキストへ結合する。実証した llama-server の同梱テンプレートは通常
  chat message の本文を検査し、この形式を含む要求を HTTP 400 で拒否する。後続実装
  は通常 message 形式とこの検査を使い、PFML3 全文を本文に入れる pass-through 形式を
  使わないこと。pass-through は本文検査を迂回でき、予約トークンで入力を変えられる。
  別モデルやサーバ版でこの検査がない場合も、送信前に拒否または無害化する必要がある。
- 実証したのは 0.8B Q4_K_M、CPU、上記 llama.cpp commit の組み合わせである。
  他サイズ、別ビルド、GPU、別サーバ実装の互換性は未確認。
- `max_tokens: 768` は内蔵上限を合わせるが、内蔵エンジンの追加上限
  `min(768, prompt_token_count * 4 + 64)` までは API パラメータだけでは再現しない。
  `stop` と応答サイズ上限も後続実装で適用する。
- API はローカル loopback の HTTP でのみ実証した。認証、TLS、外部ネットワークへの
  接続設定は本 Issue の対象外。

## 自動確認

`crates/translate/tests/llama_server_compatibility.rs` は実サーバに chat completion
を送り、assistant 応答の構造、終了理由、空でない日本語訳を確認する ignored test。
起動中のサーバを指定して次を実行する:

```text
CAYENCHAT_LLAMA_SERVER_URL=http://127.0.0.1:18931 \
  cargo test -p cayenchat-translate --test llama_server_compatibility \
  -- --ignored --nocapture
```
