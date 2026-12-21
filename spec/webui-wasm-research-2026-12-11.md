# WebUI / wasm32 調査 (#1384, #1569, 2026-12-11 — 2026-12-15 更新)

> 以下は調査当時の記録。現在の `cayenchat-webui` は GPUI の Web バックエンドを
> 既定機能なしで使い、stable でビルドできる。現行の検査範囲は
> [開発手順](development.md) を参照。

この調査は既存の Rust 部品をブラウザでも使うための実現条件をまとめる。
UI を JavaScript で作り直す案は採らない。ブラウザでも同じ GPUI の view を使う
方向を維持し、依存が対応した段階で描画を実証する。

## 1. `model` / `app` のビルド

対象は `wasm32-unknown-unknown`。`model` と `app` は `cargo check` が通る。
`app` は受信時刻を作るとき `jiff::Zoned::now` を呼ぶため、ブラウザでは
`jiff` の `js` feature を有効にする。これは wasm target のみで有効にし、native
の依存 feature と動作は変えない。

再現コマンド:

```sh
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown -p cayenchat-model --locked
cargo check --target wasm32-unknown-unknown -p cayenchat-app --locked
```

CI はこの 2 crate を専用 job で検査する。`model` / `app` と Cargo manifest /
lockfile に関わる変更で選択される。これは UI やネットワーク境界の wasm 対応を
保証するものではない。

## 2. GPUI / GPUI Kit

このリポジトリの現行版は `gpui-pre` / platform 0.3.12 と `gpui-component`
0.9.1 (D094)。`gpui-pre` には wasm 向けの executor、UUID / randomness 依存などが
含まれる。wasm target の dependency graph では `gpui-pre-platform` と `gpui-kit` の両方から
`gpui-pre-web 0.3.12` に到達する。ただし、アプリの4-pane browser entry point
はない。既存 desktop UI の依存グラフは GPUI Kit が multithreaded Web feature を有効にし、
`wasm_thread 0.3.3` が stable では使えない nightly feature
`stdarch_wasm_atomic_wait` を要求する。一方、`gpui-pre-platform` の default feature を無効にし、
GPUI Kit/native-theme を含めず `gpui-pre-web` の default feature も無効にした専用 browser
entry crate では `wasm_thread` を依存させず single-threaded Web backend を使える。
したがって desktop UI crate 全体の wasm 化や GPUI pin 更新は必要条件ではない。

上流の現行 WebAssembly ガイドは `wasm32-unknown-unknown` と `gpui-pre-web`
0.3.16 を使い、`wasm-bindgen` の browser entry point と WebGPU / WebGL2 canvas
backend を説明している。GPUI Kit のガイドは Web 対応を component showcase 用と
位置付け、完全なアプリの配布経路としては未検証としている。この上流の仕組みは
現行 pin 0.3.12 / 0.9.1 にそのまま当てはまらない。

同一 Rust view を利用する方向は維持する。必要なのは少なくとも、対応する GPUI
web backend、ブラウザ用 `cdylib` entry / loader / asset 初期化、描画 backend の確認である。
GPUI Kit は browser entry の必須依存ではない。日本語文字はブラウザに system font database があると
仮定できず、必要なフォントを bundle またはロードする必要がある。IMEs の composition
input、フォーカス、選択とアクセシビリティもブラウザで別途確かめる。上流の
WebAssembly showcase はこれらの CayenChat での動作保証ではない。

調査時点の上流資料:

- [GPUI Web platform guide](https://gpui.rs/docs/platforms/web/)
- [GPUI Kit WebAssembly guide](https://gpui-kit.com/docs/webassembly/)
- [GPUI repository](https://github.com/zed-industries/gpui)

## 3. 既存モデルと WebUI の境界

この調査で見た既存型と利用箇所から決めた共有表示モデルの境界、初期状態と
イベント更新の同一性、段階的な実装順は `spec/architecture.md` の
「Shared presentation state and host boundary」と D126 に記録した。
この節の型一覧は具体的な候補を示すものであり、`AppState` 自体を
シリアライズする決定ではない。

### 既存の protocol-independent な型

- `model::Network`, `Conversation`, `Message`, `Member` は表示状態の中心であり、デスクトップUIはこれらを直接読む。`Conversation` は表示名・topic・messages・members・`mode_label` と更新用 revision を持つ。`Member` は `nickname`、表示する最高権限の `symbol`、operator 一覧用の `operator` を分けて持つ。WebUIも同じ型を実際の表示コンポーネントで読むことを受け入れ条件とする。型の別名化や共通クレートへの移動だけでは不十分で、両UIの具体的な利用箇所をレビュー可能にする。
- 現行のデスクトップ利用箇所は `crates/ui/src/main.rs` の選択中network/conversation、`crates/ui/src/log_view.rs` の `AppState::selected_channel()` から得る `Conversation.messages` と `Message` の描画、`crates/ui/src/member_list.rs` の `Conversation.members` と `Member` 描画である。`AppState::server_messages()` もserver logの `Message` 参照を返す。後続実装ではWeb側にも対応する具体的な参照箇所を作り、同じmodel型と表示関数を使うことを差分で確認する。
- これらの型には `Conversation.revision` や `Message` 内の表示用計算結果など、デスクトップの再描画や描画最適化に関わる状態もある。wasm向けの複製 DTO を先に作るのではなく、利用箇所を確認して表示に必要な共有フィールドとUI固有状態を整理する。共有型変更はデスクトップの保持量・描画経路に影響しないことをサイズと既存性能基準で確認する。

- `model::Network`, `Conversation`, `Message` は表示状態の中心。ただし
  `Conversation.messages` と `members` は `Vec`、`Message` は表示用の
  `Highlights` / `Links` と複数の flag を含む。現時点でこれらの型は Serde の
  wire format ではない。
- `model::Timestamp` は epoch milliseconds、`TimeOfDay` は分単位で、JSON の
  数値に写せる。`NativeMessageId` と `ServicesAccount` は入力値を制限する独自型で、
  シリアライズには明示的な表現が要る。
- `app::Selection`, `ConnectionStatus`, `NetworkConfig`, `HistoryResume` や
  `app::groups` の表示ツリーは app が公開する値だが、`AppState` 自体は private な
  collection / index / pending request を持ち Serde 化されていない。
- `MessageMeta.server_time`、`TimelineLine`、重複検査や history request の内部状態は
  実行時向け。`SystemTime`、`HashMap` / `HashSet` の index と pending state を
  そのまま browser に渡す形にしない。

### IRC に固有の値

- `model::ConversationKind::Private.peer_key` は IRC adapter が折り畳んだ nickname
  key。`Conversation.mode_label` は接続中 channel の表示用 mode label。
- `CaseMapping` は `irc-core` の IRC 固有型で、`model` が持つのはプロトコル非依存の
  `model::names::NameRule`。IRC adapter が `CaseMapping::rule()` で変換して
  model/app に渡す。`app::ConnectionStatus` は backend が接続段階を対応付ける
  プロトコル非依存の表示状態。
- `irc-core` の `Event` には IRC command / numerics、IRCv3 tags、CAP と各機能設定、
  channel/member modes、role prefix symbols、server-time / msgid / account、
  nickname、channel target がある。これらは backend adapter 内に置き、共有表示型に
  wire message や IRC parser の型を漏らさない。
- メンバーの権限は backend の IRC `MemberMode` と PREFIX mapping から解釈し、現在は
  `model::Member` の `symbol` と `operator` に反映する。

### ホストに固有の値とシリアライズ上の障害

- 接続先、TLS、nickname、auto-join、SASL などの profile は
  `storage::ServerProfile` / `Settings` に属する。設定ディレクトリや window/layout
  file の `PathBuf`、ファイル chooser、credentials backend はホスト側である。
- passwords と upload API keys は `storage::credentials` に隔離され、共有データに
  含めない。ブラウザへ配る読み取り専用 view に接続設定や credential を含めない。
- `model::Attachment.bytes` は `Arc<[u8]>`。大きさの上限、転送形式と寿命を決めない
  まま JSON に載せると不要な複製とメモリ増加を招く。
- `AppState` の内部 index、`SystemTime`、`Arc` / boxed range collections、非 Serde
  の domain type は通信境界へ直接渡さない。`AppState` は選択・未読・履歴要求・検索index等を含む調整器で、表示用データ型ではない。

### 決定する共通化と責務

- 共通表示の候補は既存 `model` 型 (`Network`, `Conversation`, `Message`, `Member`) と、プロトコルに依存しない `app::ConnectionStatus`。デスクトップUIが既に利用している型を基準とし、WebUIでも同じインスタンスのデータを同じ表示ロジックへ渡す。
- `AppState` はアプリケーション調整境界に残す。現在 `AppState` は desktop の選択・未読状態も保持するが、これらは共通表示値ではなく frontend ごとの interaction state として扱う。接続設定 (`NetworkConfig` / `storage::ServerProfile`)、資格情報、ファイルパス、ウィンドウ状態、接続ハンドル、IRCセッションなどhost専用データも共有表示モデルに混ぜない。必要な表示値は既存のmodel/app型として構造的に保持する。
- IRC adapter は IRC event とIRC固有の case mapping / modes / metadata を既存 model/app のプロトコル非依存な表示値に変換する。WebUIはこの adapter やIRC wire型に依存しない。別プロトコルの adapter も同じ表示型を供給できる。
- 表示ロジックの共有は型共有と同じ受け入れ条件に含める。GPUI依存の描画部品とwasm browser entry / backendの境界を分け、GPUI-freeな表示整形・選択可能なview logicは両targetから使える位置に置く。UI部品のGPL境界とcoreのMPL境界を越えて依存させない。
- 初期状態とリアルタイム更新は同じ表示型を使う。transportが必要とする encoding / schema / HTTP、認証とOrigin/Host検査は通信層に閉じ、表示型はJSONや特定transportに依存させない。AppState全体のserializationは禁止する。共有型の利用に投影は必須ではない。transportが projection を必要とする場合だけ、公開 allowlist とサイズ・寿命の上限を通信境界で定める。
- WebUI無効時にweb向けの全件コピー・変換を常時行わない。モデル共有は余分な投影を作る意味ではなく、両UIが同じ型を読むことを指す。更新配信に必要な差分/複製は後続設計で必要性、上限、寿命を定める。

### 実装段階と確認条件 (#1596–#1598)

1. #1596: 既存型、desktop利用箇所、wasm制約と責務境界を調査し、この節と decisions に記録する。旧 `web_snapshot` wire DTO / serde依存およびsnapshot専用ログ分類は採用しない。
2. #1597: model/app表示モデルと表示ロジックを必要最小限に整理し、Desktop UIで共通型を実際に使う。初期化は `AppState::with_networks`、更新は adapter event から `AppState::apply` と desktop描画箇所まで追い、型のlayout / messageサイズと desktop の再描画・ログ経路を既存基準と比較する。
3. #1598: WebUIをdesktopと同じ表示型および共有表示ロジックで描画し、その初期表示とイベント更新の利用箇所をコードとテストで示す。GPUI の single-threaded browser entry は wasm 向けに別 crate に置き、Web backend の描画も確認する。model/app の wasm check だけを WebUI 実装完了の証拠としない。

### #1571 の初期snapshot表示 (#1598 の browser entry)

`crates/webui` は同一 origin の `/api/snapshot` を受け取り、ホストから届いた ID と
初期表示値を共有 `AppState` / model に復元してから GPUI view を開く。接続状態、会話名、
topic、members、messages を desktop と同じ model 型で読む。snapshot の各ログ行のdisplay
timeだけは HTTP形式にある文字列のため、取り込み時に `TimeOfDay` として解釈し、WebUIの
会話IDごとの描画行に含める。描画行はログ本体の複製ではなく、GPUI表示用に安全化・整形した
キャッシュである。members表示は最大100件に制限し、残りの件数を示す。channel名、
member labelは描画時に、senderとmessage本文はキャッシュ作成時にそれぞれ
`model::display::shown_line` を通す。本文は先に `model::display::strip_formatting` を通す。
browser entry は host connection、
profile、credentials を持たず、`AppState` を serialize しない。更新イベントの購読と再同期は
後続 part に残す。

desktop の Kit/native-theme 依存は使わず、GPUI 0.3.12 の single-threaded Web backend を
選ぶ。`gpui-pre-web` multithreaded feature を無効にして stable wasm target で build する。
標準の UI family `.SystemUIFont` に対応する IBM Plex Sans をアセットとして登録する。
loader は静的な HTML で、同一 origin の `/api/snapshot` を取得してから
`start(snapshot)` に渡す。HTTP server / transport はこの issue の対象外。
WebUI はHTTP応答のデシリアライズ専用型から、ホストが割り当てた network / conversation ID、
接続状態、会話、メンバー、ログを既存の `AppState` / `model` に取り込んで描画する。
この型は transport schema であり、別の表示モデルではない。会話選択IDはWebUIの操作状態として
保持し、snapshotに含まれる全会話を一覧から切り替える。初期選択がない場合も個人会話を含む
最初の会話を選ぶ。メンバー欄は高さを制限して独立スクロールし、ログ領域を確保する。
`members` または `messages` が省略された会話は詳細未取得と表示し、空の詳細として扱わない。
snapshot全体の省略数も表示する。snapshot取得失敗・不正な本文は画面に一般的な読み込み失敗を
表示する。ログ本文とsenderは上記の共通display gateを通す。
初期snapshotのログは最大保持行数内で受信時に一度だけ安全化・整形し、会話IDごとの不変な
描画行として保持する。再描画ではその共有参照を仮想リストへ渡し、可視行のみ要素化する。
WebUIは接続設定・資格情報・host接続を持たず、
初期値や `AppState` 全体をserializeしない。HTTP境界の有効化・認可・安全性は #1570 に残す。
初期snapshotの取り込みは `cayenchat-webui` のテストで確認する。リアルタイム更新は後続part。

画面の現在の構成は `spec/architecture.md` の「Browser screen (#1386)」を参照する
(上の会話一覧・members 100件までの表示は #1571 当時のもの)。

開発時の描画確認は次で再現できる。`wasm-bindgen-cli` は lockfile の `wasm-bindgen`
と同じ 0.2.128 を使う。生成物は worktree の一時領域に置き、静的ページを配信する。
ページと `/api/snapshot` は同一 origin から配信する必要がある。静的ファイルだけを置く
場合は、API path を #1570 の loopback endpoint に転送する reverse proxy を使う。

```sh
cargo test -p cayenchat-webui --locked
cargo build --target wasm32-unknown-unknown -p cayenchat-webui --lib --locked
mkdir -p target/tmp/webui-site/pkg
cp crates/webui/web/index.html target/tmp/webui-site/index.html
wasm-bindgen --target web --out-dir target/tmp/webui-site/pkg \
  "$CARGO_TARGET_DIR/wasm32-unknown-unknown/debug/cayenchat_webui.wasm"
python3 -m http.server 8765 --directory target/tmp/webui-site
```

Chromium headless の WebGL2 / SwiftShader で canvas に初期 snapshot の行が描かれる。
WebGPU が使えない環境では WebGL2 fallback を選ぶ。スクロール、resize、日本語 IME 等の
ブラウザ固有動作は次の #1592 の確認結果を参照する。#1592 の2秒後の追加行は当時の
browser entry のデモ更新であり、現在の初期snapshot経路には含めない。

#### #1571 の検証結果 (2026-12-19)

- `cargo fmt --all` を実行し、`cargo test -p cayenchat-webui --locked` の3件が成功した。
  snapshot値を既存 `AppState` に入れ、ホストのID、status、topic、members、messages と
  表示時刻が保持されることをテストする。
- `cargo build --target wasm32-unknown-unknown -p cayenchat-webui --lib --locked` が成功した。
- wasm-bindgen 0.2.128 で生成した browser entry を Chrome for Testing 155.0.8059.84 の
  headless WebGL2 / SwiftShader で起動した。同一originのローカルHTTP fixtureからsnapshotを
  取得し、接続状態 `Connected`、`#cayenchat`、`@alice` / `bob`、日本語の初期ログと
  snapshot時刻 `12:34` の描画を確認した。API fixtureを使ったブラウザ確認であり、実アプリの
  WebUI server 起動・配信設定のE2E確認ではない。

#### #1711 初回レビュー指摘への対応 (2026-12-19)

- 初期snapshotの全会話を選べる行を追加し、表示中の会話IDをWebUIの状態として保持する。
  初期選択はchannelに限らず先頭の会話とし、個人会話だけのsnapshotでもログを表示する。
- メンバー欄を画面高の1/4（最大96 px）の独立スクロール領域にし、snapshot全体の省略数と、
  詳細が省略された会話の未取得状態を表示する。ログ行はsnapshot読込時に一度だけ安全化し、
  再描画時は会話ごとの共有キャッシュから可視行を渡す。
- `cargo test -p cayenchat-webui --locked` の4件、WebUIのclippy、wasm buildが成功した。
  複数channel、個人会話のみ、詳細省略を回帰テストに追加した。ブラウザの小画面・多人数確認は
  640×400と640×260の画面で、多人数fixtureのログ行が残ることを確認した。Xvfb上のChromeで
  `#beta` をクリックし、選択状態・メンバー・ログの切替も確認した。実アプリHTTP server /
  reverse proxyのE2Eは未実施。

#### #1711 2回目レビュー指摘への対応 (2026-12-19)

- IME確認欄をviewportの360 px境界だけで表示すると、会話一覧とメンバー欄を加えた高さが
  ログ領域を押しつぶしていた。ログに40 pxを確保し、外側余白、見出し、会話選択、メンバー欄、
  省略表示、IME欄とgapを含む高さが足りる場合だけIME確認欄を表示する。小さいviewportでは
  余分な固定欄を隠し、220 px未満では見出し・会話名・接続状態を一行にする。
- 多人数fixtureを使い、Chrome for Testing 155.0.8059.84 / Xvfbで380×165、380×359 / 360 / 361、
  640×360、640×260、640×400の実viewportとcanvas寸法を照合した。すべての寸法で初期ログ1行が
  見え、IME確認欄は640×400で表示、640×360以下で非表示になった。380×165では一行見出しと
  メンバー欄の後にログが残ることを確認した。少人数fixtureでも380×165と640×260を確認した。
- 実アプリHTTP server / reverse proxyを結合したE2Eは今回の確認に含めていない。

#### #1711 レイアウトの簡素化 (2026-12-19)

上の2回目・#1592 の IME 確認欄、360 px / 220 px の境界、固定高さの足し算は、その時点の
検証記録として残す。現在の閲覧画面にはどれも存在しない。

- **製品要件**: 初期snapshotの会話を選び、ログを読めること。見出し、接続状態、会話一覧、
  メンバー、省略案内は高さの上限が viewport の半分のスクロール領域 (`info`) にまとめ、
  ログは残りの高さを使う。省略案内もこの領域のスクロールで読める。画面サイズごとの
  条件、固定の最小サイズ、折り返しの手計算は持たない。IME確認欄は閲覧画面から外した。
  入力対応は今回の範囲外。
- **検証条件（要件ではない）**: Chrome 154 / Xvfb で CDP の実 viewport (CSS px) を
  設定し、多人数・省略案内あり (101人) と少人数 (ログ30行) の fixture を、Desktop の
  初期ウィンドウ 960×600、小さい表示 640×360、最小ウィンドウ 320×240、参考の極端な縮小
  380×165 で確認した。各寸法で `innerWidth/innerHeight` が指定値に一致した。
- いずれの寸法でも初期ログが見えた。`info` 上の wheel でメンバーと省略案内まで、
  ログ上の wheel でログ行まで到達できた。960×600 から縮小し再拡大した後も `#beta` の
  クリックで会話を切り替えられた。380×165 でも同じ結果で、全項目の同時表示は求めない。
- 実アプリHTTP server / reverse proxyを結合したE2Eは今回の確認に含めていない。

## 5. #1592 のブラウザ検証 (2026-12-16)

### 確認した表示と修正

- `BrowserChat` は初期行と更新行の両方を `AppState` の同じ conversation から読み、
  `model::Message` の安全化・整形を通して GPUI に渡す。2 秒後の更新は引き続き
  `AppState::apply` を使う。#1598 の `cargo test -p cayenchat-webui --locked` はこの
  初期状態・更新状態の共有を確認する。
- 高さ 165 px では見出しとログを単純に縦積みすると追加行が領域外に隠れ、スクロールも
  できなかった。ログを GPUI の可変行高 `List` / `ListState` に置き、残りの高さを使う
  ようにした。高さ 360 px 未満では余白を縮める。Chrome の狭い viewport では行を折り返し、
  ログの既定位置は上端、新しいイベントを追加した後は末尾へ移動する。手動スクロールで他の
  行を読める。
- 高さ 140 px 未満では見出し、チャンネル名、接続状態を一行に並べ、ログの高さを確保する。
  Chrome for Testing 155.0.8059.84 で実 viewport を 380×110 px にして、初期行を表示し、
  ログ上の wheel 操作で折り返した更新行も読めることを確認した。
- フォント初期化は既存の IBM Plex Sans asset 登録を使い続ける。テストした Chrome と
  Firefox の画面で初期行・更新行の日本語が表示された。これは両ブラウザ・同環境での
  描画確認であり、他の OS におけるフォント fallback の保証ではない。
- IME 確認欄は高さ 360 px 以上で表示する。以前の 220 px 境界では 380×220〜240 で欄が
  ログ領域を押し出し、ホイールでも読めなかった。高さ 360 px 未満では欄を隠して余白を縮め、
  220 / 240 / 299 / 359 px で両行が読めることを Chrome for Testing と Firefox ESR で確認した。
  実 viewport で 380×359 / 360 / 361 も確認し、359 px では欄を隠して両行を表示、360 px と
  361 px では欄と両行を表示した。境界の上下で wheel を操作しても両行を読めた。800×450 に
  戻した後も両行と IME 確認欄が表示される。

### 確認済みの環境と範囲

- Chrome for Testing `155.0.8059.84`、Playwright Core `1.66.0`、Xvfb、SwiftShader。
  GPUI は WebGPU を使用できないとき WebGL2 に fallback し、初期行と更新行を描画する。
- Chrome で 800×450 から 380×165 に変更し、行の折り返しとホイールスクロールを確認した。
  更新行が小さい viewport で表示され、ホイールを上へ動かすと初期行、下へ戻すと更新行を
  読めた。800×450 に戻したとき両方の行が見える。
- Firefox ESR `153.6.0` では WebDriver BiDi の実 viewport を使い、800×450 → 380×165 →
  800×450 の resize、更新後の末尾表示、ホイール上下、行末の表示を確認した。各段階で
  `innerWidth` / `innerHeight` と canvas backing size が指定した寸法に一致した。380×165
  でも初期行と更新行を上下スクロールで切り替えられ、日本語の行末まで読めた。
  以前の kiosk 確認は Firefox の viewport が 500×148 で、380×165 の画面全体キャプチャが
  右端で切れていた。ページの viewport screenshot では行末まで表示され、ホイールで両行を
  切り替えられたため、そこで見えた切れとスクロール不能は WebUI の不具合ではなかった。
  Firefox の自動 screenshot は WASM 描画前に撮影して空画面になるため、BiDi screenshot
  は描画後に取得する。

### 再現手順

`wasm-bindgen-cli` は lockfile と同じ 0.2.128 を使う。ビルド出力は共有
`$CARGO_TARGET_DIR`、site と一時的な Playwright install は worktree の `target/tmp/` に置く。

```sh
npm install --prefix target/tmp/pw --offline --no-audit --no-fund --ignore-scripts \
  https://registry.npmjs.org/playwright-core/-/playwright-core-1.66.0.tgz
cargo test -p cayenchat-webui --locked
cargo build --target wasm32-unknown-unknown -p cayenchat-webui --lib --locked
mkdir -p target/tmp/webui-site/pkg
cp crates/webui/web/index.html target/tmp/webui-site/index.html
wasm-bindgen --target web --out-dir target/tmp/webui-site/pkg \
  "$CARGO_TARGET_DIR/wasm32-unknown-unknown/debug/cayenchat_webui.wasm"
python3 -m http.server 8765 --directory target/tmp/webui-site
```

Playwright は次の Chrome を `executablePath` に指定し、以下の起動引数で Xvfb 下に起動する。
`HOME` をテスト用に切り替える場合も、実行前に Chrome の絶対パスを取得しておく。

```text
~/.cache/puppeteer/chrome/linux-155.0.8059.84/chrome-linux64/chrome
--ozone-platform=x11 --use-gl=angle --use-angle=swiftshader
--enable-unsafe-swiftshader --disable-features=Vulkan
```

Playwright の page viewport を 800×450 にしてページを開き、4 秒以上待つ。次に
`page.setViewportSize({width: 380, height: 165})` を呼び、ログ上で
`page.mouse.wheel(0, -80)` と `page.mouse.wheel(0, 80)` を行う。画面では接続状態、折り返した
日本語の更新行、スクロールで切り替わる初期行と更新行を確認する。確認欄の境界は高さ 220 / 240 /
359 / 360 / 361 px の順に確認する。359 px では欄が隠れて両行が表示されること、360 px と
361 px では欄と両行が表示されることを確認する。各段階で wheel 下・上を試し、両行を読めることを
確かめる。220 / 240 px では確認欄が隠れ、狭い画面のログ表示を優先する。
最後に 800×450 に戻し、両方の行と IME 確認欄が表示されることを確認する。続けて 380×165 に
戻して `page.reload()` し、WASM の初期化と 2 秒後の更新が終わるまで 5 秒待つ。更新行が末尾に
表示され、wheel 上下で初期行と更新行を切り替えられることを繰り返し確認する。再拡大で両行が
同時に見えることも確認する。

Firefox ESR の確認では profile directory を先に作り、`--remote-debugging-port` を指定して
起動し、WebDriver BiDi で `browsingContext.setViewport` を 800×450、380×165、800×450 の
順に呼ぶ。各寸法で `innerWidth` / `innerHeight` と canvas の `width` / `height` を記録し、
要求寸法と一致することを先に確認してから撮影する。380×165 で `input.performActions` の
wheel を上下に行い、スクリーンショットで初期行・更新行と折り返した日本語の行末を確認する。
続けて viewport を 380×165 にしたまま `browsingContext.reload` し、2 秒後の更新行が表示された
ことを確認した後に上下 wheel と 800×450 への再拡大を行う。
Firefox の全画面 screenshot や kiosk の画面寸法だけでは page viewport を示せないため、
それらの切り取りを viewport の表示欠けと判定しない。

### 未検証と制約

- WebUI の IME 確認欄は高さ 360 px 以上のときに表示する。GPUI Kit の desktop UI crate には
  依存せず、既存 `gpui-base` の `InputState` / `Input` を使い、送信処理や独自 composition
  実装は加えない。Chrome for Testing `155.0.8059.84`、Xvfb、独立 D-Bus session、IBus
  `mozc-on` で欄に focus し、`xdotool type nihongo`、Space、Return を行った。composition
  中の「にほんご」と変換候補「日本語」を描画し、確定後に欄に「日本語」が一度だけ残ることを
  確認した。確定の再描画には最大 2 秒待った。イベントログに `compositionstart`、複数の
  `compositionupdate`、`compositionend` があった。
- Chrome の IME 確認は次のように再現する。Chrome for Testing は
  `~/.cache/puppeteer/chrome/linux-155.0.8059.84/chrome-linux64/chrome` を Playwright の
  `executablePath` に渡す。Xvfb と独立 D-Bus session 内で `GTK_IM_MODULE=ibus`
  `QT_IM_MODULE=ibus` `XMODIFIERS=@im=ibus` を設定し、`ibus-daemon --daemonize --replace
  --xim --panel disable` の後 `ibus engine mozc-on` を選択する。WebUI を 800×450 で開き、
  IME 確認欄をクリックして `xdotool type --clearmodifiers --delay 110 nihongo`、
  `xdotool key space`、`xdotool key Return` を実行する。欄の preedit・候補・確定結果を撮影し、
  確定後は 2 秒待って「日本語」が一度だけ表示されることを確認する。
- Firefox の実 viewport で resize、wheel、行末を確認済み。確認欄の境界 359 / 360 / 361 px でも
  上下 wheel で初期行と更新行を読めることを確認した。Firefox の IME composition と確定、
  他のブラウザ・OS・IME、他 OS の日本語 font fallback は未検証。高さ 360 px 未満では IME
  確認欄を隠し、ログ一覧が利用可能な高さを優先する。高さ 220 px 未満では見出し、チャンネル名、
  接続状態を一行に並べる。Chrome for Testing 155.0.8059.84 では実 viewport 380×110 px で
  初期行を表示し、wheel 操作で更新行を読めることを確認した。

各実装のレビューでは、該当段階のUIにおける共通型・表示ロジックの使用箇所、初期表示と更新の一致を確認する。WebUIに通信境界を設ける場合はAppState/host専用型を境界へ露出しないこと、公開項目・サイズ上限・無効時に余分な複製がないこと、protocol adapterがIRC型を表示層へ漏らさないことも確認する。配信・Host/Origin検証・認証は親Issueの通信基盤の範囲であり、#1597/#1598 の前提工程にはしない。性能影響があるログ・イベント経路は `spec/performance.md` の比較基準に従う。

この調査段階ではsnapshot wire schema、snapshot生成API、HTTP transportは定義・実装しない。

## 4. 読み取り専用 Web 配信の制約

- default は loopback bind にする。LAN / public bind は明示的な opt-in とし、TLS
  終端と認証された reverse proxy 等を前提にする。loopback だけでも、ブラウザは
  外部サイトから loopback へリクエストできるため認証と Origin 検証を省略しない。
- UI と API は同一 origin で配信し、CORS は許可しない。API は表示に必要な
  allowlist の読み取り操作だけを実装し、IRC コマンド、発言、設定変更、credential
  操作を提供しない。
- ブラウザ由来の要求は `Origin` を scheme / host / port 全体で厳密比較し、欠落、
  `null`、不一致を拒否する。`Host` を許可された bind host と比較して DNS rebinding
  を防ぐ。Origin はブラウザ外のクライアントが偽装できるため、認証の代わりには
  ならない。
- セッション認証を使う場合は推測困難な token と `HttpOnly`, `SameSite=Strict`,
  `Secure` cookie を検討し、読み取り以外の method は存在させない。外部公開では
  TLS、認証、最小権限、rate / response size limit とログからの token 秘匿が必要。
- 詳細な認証方法、共有 snapshot、HTTP endpoint と transport は後続 issue で決める。

参考: [OWASP CSRF Prevention Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html)、
[OWASP DNS rebinding test guide](https://owasp.org/www-project-web-security-testing-guide/latest/15-Client-side/19-DNS_Rebinding/)。

## 5. 未検証事項

- 現行 0.3.12 での wasm GPUI renderer、4-pane の描画 / scrolling / resize。
- 日本語フォントの選定と module サイズ、ブラウザ IME composition とアクセシビリティ。
- WebGPU / WebGL2 を含む実ブラウザ起動と配信ヘッダー。
- 初期状態とリアルタイム更新の通信schema / transport、認証の具体方式 (後続のWeb配信実装で決定)。
