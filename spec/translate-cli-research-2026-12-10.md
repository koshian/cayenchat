# 翻訳 CLI の独立性と既定値の調査 2026-12-10

#1192（翻訳機能を CayenChat から独立させる設計調査）の 1/3 として、#1381 で調べた結果の記録です。`cayenslate` / `cayenchat translate` を、GUI・IRC・資格情報に依存しない独立した bin にできるかどうかを調べました。あわせて、翻訳元・翻訳先・モデルの既定値と、IPC が開いていないときにモデルを自分で読み込む案も扱います。現行の決定は `spec/decisions.md` の D102（ソケットと `cayenslate`）と D103（モデルの選択）にあります。

この文書は調査の記録です。CLI の実装、配布の開始、製品名やリリース時期の決定は対象外です。複数のプロセスで共有する状態は #1382、独立 GUI・配布・移行案は #1383 で扱います。

調べたコードは master の 2144a5fc（v1.3.0）です。依存の数は、Linux x86-64 で `cargo tree -e normal --prefix none` の出力から重複と `(*)` / `(proc-macro)` の印を除いた行数で、そのクレート自身も含みます。

## 1. 現行の起動経路

- `crates/ui/src/main.rs` の `main()` は、ロガーと GUI を始める前に `cli::translate_arguments` を見ます。argument 0 のファイル名（拡張子を除き、大文字小文字を区別しない）が `cayenslate` か、最初の引数が `translate` であれば、`cli::main` の戻り値で `process::exit` します。GPUI、ロガー、資格情報ストアには触れません。
- `cli.rs`（GPL-3.0-only、`ui` クレート）が使うのは次のものだけです。
  - `cayenchat_translate::{ipc, Language, ModelId, Request, MAX_INPUT_BYTES}`
  - `cayenchat_model::display::terminal_text`（端末に出す前の制御文字除去）
  - `cayenchat_storage::{load, TranslationTarget, translation_ipc_path}`
  - Windows だけ `windows_sys` の Console API（`attach_console`。リリース版が `windows_subsystem = "windows"` の GUI プログラムなので、親のコンソールに付ける）
- 配布の形：Linux は Debian パッケージの postinst が `/usr/bin/cayenslate -> cayenchat` のリンクを作ります。macOS は設定画面から `~/.local/bin/cayenslate` へのリンクを作ります（`cli_link.rs`）。Windows は利用者がバッチファイルを置きます（`spec/development.md`）。どの OS でも実体は GUI と同じ実行ファイルです。

## 2. 依存クレート

| 対象 | 依存の数 | 内容 |
|---|---|---|
| `cayenchat-model` | 6 | `serde_json` だけ |
| `cayenchat-translate`（`llama` なし） | 48 | `ureq`（rustls）、`sha2`、`markup5ever`、`log`、`libc` / `windows-sys` |
| `cayenchat-translate`（`llama` あり） | 63 | 上に加えて `llama-cpp-2`（git、D098）とビルド用の CMake・C++ |
| `cayenchat-storage` | 122 | `keyring` を除くと 34。残りの 88 は `keyring` 4.2 が Linux で引く `zbus`、`secret-service`、async 系 |
| `cayenchat-ui` | 606（`translation` 付きで 608） | GPUI（`gpui*` だけで 20）、IRC、通知、ポータルなど |

- 今の `cayenslate` は GUI と同じ実行ファイルなので、606 個すべてをリンクしています。起動時に GPUI を初期化しないとはいえ、GUI が動的にリンクするライブラリがない環境では起動できない可能性があります（`ui` のバイナリの `ldd` は未確認。5 章）。
- CLI が `storage` から使うのは、設定ファイルのパス、ソケットのパス、`Experimental` の 2 つの言語だけです。それでも `storage` は `keyring` を必ずリンクするため、資格情報ストアのクライアント（Linux では D-Bus の Secret Service）が CLI に入ります。CLI はこれを呼びませんが、「資格情報なし」をリンクの段階で保証するには、ここを切り離す必要があります。
- `irc-core`、`app`、`media`、`upload` は CLI からは使われていません。

## 3. 設定の読み込みと IPC のパス

- **設定**：`Defaults::from_settings` は `cayenchat_storage::load()` で設定ファイル全体（サーバー一覧なども含む）を読んで移行し、`experimental.translate_send_source` / `translate_send_target` だけを使います。読めないとき、壊れているときは既定値（日本語→英語）にします。読むだけで、書き込みはしません。パスは `dirs::config_dir()/CayenChat/settings.json`、テストビルドでは `CAYENCHAT_TEST_DIR` のディレクトリです。
- **ソケット**：`storage::translation_ipc_path` が決めます。
  - Unix：`$XDG_RUNTIME_DIR`、なければデータディレクトリの下の `CayenChat/ipc/translate.sock`。通常版は既存部分を解決してから名前を作るため、同じディレクトリのシンボリックリンクや `./` 表記は同じ宛先になり、未作成のデータディレクトリも作成前後で宛先が変わらない。未作成のリンク先も作成前後で同じ宛先になる。100 バイトを超える通常版のパスは `/tmp/CayenChat-<uid>/translate-<path hash>.sock`。テストビルドは `CAYENCHAT_TEST_DIR/ipc/translate.sock` を指定された表記のまま使い、長い場合だけテスト専用の短い名前にする。
  - Windows：`\\.\pipe\CayenChat-translate`（テストビルドは `-test` 付き）。転送層が `-<SID>` を付けます。
  - この関数は `dirs`、`libc`、cfg の `test-build` しか使っていないため、`keyring` なしでも書けます。
- **プロトコル**：`cayenchat_translate::ipc` にあり、GPUI には依存していません。クライアント側の `ipc::translate` / `ipc::open_panel` はすでに `translate` クレート（MPL-2.0）に入っています。
- **モデルの置き場所**：`storage::translation_model_directory`（`<データディレクトリ>/CayenChat/models`、テストビルドは `models`）。これも `dirs` だけで決まります。

## 4. 独立 bin の構成案

`cli.rs` の中身は GPUI に依存していないので、そのまま移せます。必要なのは、依存先から `ui` と `keyring` を外すことだけです。

1. **新しい bin クレート**（例：`crates/translate-cli`、名前は #1383 で決める）。依存は `cayenchat-translate`、`cayenchat-model`、設定とパスの読み込み、Windows の Console API だけにします。`cli.rs` と `cli/tests.rs` は作者自身のコードなので、MPL-2.0 にして移せます（D042。`ui` から core 側へ移すことになるため、ライセンスの変更は作者が判断します）。Windows ではコンソールのサブシステムにすれば、`attach_console` は要りません。
2. **`keyring` を切り離す**。案は 2 つあります。
   - (a) `storage` に `credentials` フィーチャー（既定で有効）を作り、`keyring` をその裏に置く。CLI は `default-features = false` で使う。
   - (b) パスと設定の型の一部を、資格情報を持たない小さなクレートや `storage` の別モジュールに分ける。
   - (a) のほうが差分は小さくて済みます。どちらにしても、パスの規則（テストビルドの切り替えを含む）は GUI と CLI で 1 か所にまとめておく必要があります。CLI 側で書き直すと、GUI とソケットのパスがずれる危険があります。
3. **テストビルド**：ソケットのパスは `storage` の `test-build` フィーチャーで変わります。CLI にも同じフィーチャーを用意し、GUI のテストビルドと組にしてビルドする必要があります。
4. **`cayenchat translate` を残すか**：GUI の実行ファイルでのサブコマンドとして残すか、独立 bin を呼ぶようにするか、やめるかは、配布と一緒に #1383 で決めます。

試作（5 章）では、`storage` の代わりに `dirs` と `serde_json` で直接読みました。依存は 56 個、`llama` 付きで 71 個で、GPUI、IRC、`keyring`、`zbus` は入りませんでした。

## 5. 検証結果

コミットしていない試作クレート（`target/tmp` の下に独立したワークスペースとして作り、master の `Cargo.lock` を写して使用）で確かめました。中身は、`ipc::translate` を試し、`ClientError::NotRunning` のときだけ `Translator::new(<モデルの置き場所>)` で自分で翻訳するものです。

**成功**

- `llama` なしのデバッグビルド：19 秒、32 MB。`cargo tree` に `gpui*`、`keyring`、`zbus`、`secret-service`、`irc-core`、`storage` はありませんでした。ロックファイルに新しいクレートは加わりませんでした。
- `llama` 付きのリリースビルド：2 分 15 秒、7.5 MB。`ldd` で見たリンク先は `libstdc++`、`libgcc_s`、`libm`、`libc` だけです（X11、Wayland、D-Bus はなし）。
- `llama` なしで IPC が開いていないとき：`this build has no translation engine` で終了コード 1 になりました（`Error::Unavailable`）。
- IPC が開いていないときの自前の読み込み（0.8B、ハッシュ確認済みのファイル、AMD Ryzen 7 PRO 8840U、CPU のみ）：
  - `Hello, how are you?`（en→ja）→「こんにちは、お元気ですか？」
  - 既定の日本語→英語 →「Hello, how are you?」
  - `--from auto --to ja` で `Bonjour` →「こんにちは」
  - どれも起動から終了まで 1.8〜2.0 秒でした（毎回の SHA-256 確認 0.34 秒を含む）。最大常駐メモリは 933 MiB。
- ダウンロードしていないモデル（`--model 2b`）を指定したとき：`the translation model is not downloaded` で終了コード 1 になり、別のモデルは使いませんでした。
- `cargo test -p cayenchat-translate`：90 件すべて成功（IPC のクライアントとサーバーのテストを含む）。

**未確認**

- 試作から起動中の CayenChat への IPC 経路。`ipc::translate` は今の `cli.rs` と同じ関数で、既存のテストで確かめられていますが、試作のバイナリから実際のアプリに対しては試していません。
- `ui` のバイナリの `ldd` と、GUI のライブラリがない環境で今の `cayenslate` が起動するかどうか（`ui` はビルドしていません）。
- macOS と Windows でのビルドと動作（Windows のコンソールのサブシステムを含む）。
- 2B 以上のモデルでの自前読み込み（D103 のメモリ確認がそのまま働くはずです）。

**障害**

- 今の構成のまま `storage` を使うと、`keyring` と D-Bus のクライアントがリンクされます。「資格情報なし」をリンクの段階で保証するには、4 章の (a) か (b) が必要です。
- `ipc::ClientError::NotRunning` は「アプリが起動していない」と「翻訳がオフ」を区別しません（どちらも誰も待ち受けていない）。このため、IPC が開いていないことだけを条件に自前で読み込むと、利用者がオフにした翻訳を CLI が勝手に動かすことになります（6.3）。

## 6. 既定値と優先順位

### 6.1 今の振る舞い

| 項目 | `cayenslate`（標準出力） | `cayenslate --panel` | 翻訳ウィンドウ（自分で開いたとき） |
|---|---|---|---|
| 翻訳元 | 「翻訳して送信」の翻訳元（既定は日本語）。`--from auto` で自動検出 | 同じ（必ず具体的な言語を送る） | 自動検出 |
| 翻訳先 | 「翻訳して送信」の翻訳先（既定は英語） | 同じ | OS のロケールの言語（`translate_pair::system_language`。ないときは英語） |
| モデル | 指定がなければアプリが決める：**既定のモデル**（`translation_model`。`Use::Received` と同じ）。「翻訳して送信」のモデルではない | 指定がなければ、開いているウィンドウで選んでいるモデル。なければウィンドウの設定 | ウィンドウの設定（`translate_panel_model`。未設定なら既定） |

気になる点が 2 つあります。

- 言語は「翻訳して送信」に合わせているのに、モデルは既定のモデルになっています。「翻訳して送信」のモデル（`translate_send_model`）とは一致しません。
- `--panel` に言語を付けないと、CLI が日本語→英語を明示して送るため、ウィンドウの既定（自動検出→ロケール）が上書きされます。`spec/development.md` の Windows の例にあるとおり、`--to ja` だけを付けると日本語→日本語になってエラーになります。

### 6.2 パネルとそろえる案

翻訳元を **自動検出**、翻訳先を **OS のロケールの言語** にする案です。翻訳ウィンドウと二度コピーの既定と同じになります。

- 利点：設定ファイルを読まなくても既定値が決まるので、独立 bin が設定に依存しなくて済みます。`--to ja` だけで「何語でも日本語へ」になります。`--panel` で開いたウィンドウの言語もそろいます。
- 欠点：今の「何も付けなければ日本語→英語」から変わります。自動検出はモデルに任せており、言語判定のライブラリは使っていません（D100）。翻訳元が自動検出なので、CLI の側では原文の言語がわかりません。そのため、ロケールが日本語の利用者が日本語の文を渡すと日本語へ翻訳されることになり、ほとんど何も変わらない文が返ります。
- これを避けるには、ロケールの言語が日本語か英語のときに限り、翻訳先を指定しない（`target: None`、モデルの日英切り替え。D100 のウィンドウの「自動（日⇔英）」にあたる）方法があります。そうすれば、日本語の文は英語へ、英語の文は日本語へ翻訳されます。`target: None` は日本語と英語にしか使えず、翻訳元を指定すると組み合わせられません（`BadInput`）。そのため、使えるのは翻訳元が自動検出のときだけです。
- **推奨**：独立 bin では、翻訳元を自動検出にします。翻訳先は、ロケールが日本語か英語なら日英切り替え、それ以外なら OS のロケールの言語にします。`--from` を指定したときに翻訳先を省いた場合は、ロケールの言語にします（`--from` と同じ言語になるときは、今のとおり使い方の誤りとして扱います）。今の「翻訳して送信」に従う既定を、互換のために `cayenchat translate` に残すかどうかは #1383 で決めます。これは振る舞いの変更なので、実装する PR で D102 を更新する必要があります。

### 6.3 明示した `--from` / `--to` / `--model` の優先

- 優先順位は、明示した値 > そのコマンドの既定です。この点は今と同じで、変える理由は見つかりませんでした。
- `--model` で指定したモデルがダウンロードされていなければエラーにし、別のモデルでは代えません（D103）。自前で読み込むときも同じ規則にできることを、試作で確かめました（`Translator::submit` が `NoModel` を返す）。
- `--model` を付けないとき：
  - IPC 経由なら今のとおり（アプリが決める）。
  - 自前で読み込むなら、設定の `translation_model` を読むか、0.8B 固定にするかを決める必要があります。設定から独立させるなら 0.8B 固定、GUI と同じ結果にするなら設定を読む、という違いになります。推奨は、6.1 の不一致もあわせて、モデルの既定を「翻訳ウィンドウのモデル」（`translate_panel_model`、未設定なら既定）に統一することです。CLI はウィンドウと同じ「外から来た文章」の入口だからです。
- `--from auto` だけが自動検出という規則（D102）は、6.2 の案を採っても `--from auto` を受け付け続ければ互換になります。

### 6.4 IPC が開いていないときのモデル読み込み

試作で動作を確かめました。0.8B なら 1 回 2 秒、最大常駐メモリは約 0.9 GiB でした。採るなら次の条件が必要です。

1. **翻訳のスイッチに従う**。`NotRunning` は「起動していない」と「オフ」を区別しないため、設定の `experimental.translation` が `true` のときだけ自前で読み込みます。D102 の「オフのときは呼び出し側のためにモデルを読まない」を守るためです。区別するには、設定を読むか、アプリが「オフ」を応答する形に変えます（後者はソケットを開き続けることになり、D102 と合わないので推奨しません）。
2. **ライセンスへの同意**：モデルのファイルは GUI で同意してから取得したものに限ります。CLI はダウンロードしません（取得は GUI だけ）。
3. **毎回の読み込みの費用**：プロセスごとにハッシュの確認と読み込みをします。0.8B で約 2 秒、大きいモデルではもっと長くかかります。D103 のメモリ確認は各プロセスの中だけで働くため、CLI を並べて起動すると同じモデルが複数メモリに載ります。ハッシュの結果を使い回す、常駐する翻訳プロセスを持つ、プロセスの間で 1 つのモデルを共有する、といった対策は #1382 で扱います。
4. **アプリとの競合**：CLI が読み込んでいる間にアプリが起動しても、メモリに 2 つ載るだけで、結果が混ざることはありません。ソケットは、アプリが待ち受けるときに作るだけです。
5. `--panel` は自前で読み込んでも意味がない（ウィンドウがない）ので、今のとおりエラーにします。

## 7. #1382・#1383 への引き継ぎ

- #1382：6.4 の 3（プロセス間のモデル共有、ハッシュ確認の使い回し）と、`NotRunning` と「オフ」の区別。
- #1383：bin の名前と配布（Debian のリンク、macOS のリンク、Windows のバッチ）、`cayenchat translate` を残すかどうか、4 章の (a)/(b) の選択、`cli.rs` を MPL-2.0 で core 側へ移すことの作者の判断、6.2 の既定値の変更を D102 にどう書くか。
