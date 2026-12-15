# WebUI / wasm32 調査 (#1384, #1569, 2026-12-11 — 2026-12-15 更新)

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
含まれるが、現行 dependency set に browser window backend の
`gpui-pre-web` はなく、4-pane の web entry point もない。現行 pin で
`cargo check --target wasm32-unknown-unknown -p gpui-pre --locked` を試すと、
依存 `wasm_thread 0.3.3` が stable では使えない nightly feature
`stdarch_wasm_atomic_wait` を要求して失敗する。したがって `model` / `app` の
成功から GPUI 描画可能とは結論できず、現行版で描画、スクロール、リサイズ、
日本語、IME を動かす検証コードは残さない。

上流の現行 WebAssembly ガイドは `wasm32-unknown-unknown` と `gpui-pre-web`
0.3.16 を使い、`wasm-bindgen` の browser entry point と WebGPU / WebGL2 canvas
backend を説明している。GPUI Kit のガイドは Web 対応を component showcase 用と
位置付け、完全なアプリの配布経路としては未検証としている。この上流の仕組みは
現行 pin 0.3.12 / 0.9.1 にそのまま当てはまらない。

同一 Rust view を利用する方向は維持する。必要なのは少なくとも、対応する GPUI
web backend と Kit の組み合わせ、ブラウザ用 `cdylib` entry / loader / asset 初期化、
描画 backend の確認である。日本語文字はブラウザに system font database があると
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

- `model::Network`, `Conversation`, `Message`, `Member` は表示状態の中心であり、デスクトップUIはこれらを直接読む。WebUIも同じ型を実際の表示コンポーネントで読むことを受け入れ条件とする。型の別名化や共通クレートへの移動だけでは不十分で、両UIの具体的な利用箇所をレビュー可能にする。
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
  key。`Conversation.modes` は IRC channel mode letters。
- `model::names::CaseMapping` と `app::ConnectionStatus` は、現在は IRC の接続と
  ISUPPORT CASEMAPPING を反映する。
- `irc-core` の `Event` には IRC command / numerics、IRCv3 tags、CAP と各機能設定、
  channel/member modes、role prefix symbols、server-time / msgid / account、
  nickname、channel target がある。これらは backend adapter 内に置き、共有表示型に
  wire message や IRC parser の型を漏らさない。
- メンバーの権限は `irc-core::MemberMode` と PREFIX mapping で表現される。
  現在 app の `Conversation.members` は mock 用の名前だけで、role と nick を別々に
  表現しない。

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
- `AppState` はホストと表示間の調整境界に残す。接続設定 (`NetworkConfig` / `storage::ServerProfile`)、資格情報、ファイルパス、ウィンドウ状態、接続ハンドル、IRCセッション、未読・選択などホストまたはフロントエンド固有の状態は、共有表示モデルに混ぜない。必要な表示値は既存のmodel/app型として構造的に保持する。
- IRC adapter は IRC event とIRC固有の case mapping / modes / metadata を既存 model/app のプロトコル非依存な表示値に変換する。WebUIはこの adapter やIRC wire型に依存しない。別プロトコルの adapter も同じ表示型を供給できる。
- 表示ロジックの共有は型共有と同じ受け入れ条件に含める。GPUI依存の描画部品とwasm browser entry / backendの境界を分け、GPUI-freeな表示整形・選択可能なview logicは両targetから使える位置に置く。UI部品のGPL境界とcoreのMPL境界を越えて依存させない。
- 初期状態とリアルタイム更新は同じ表示型を使う。transportが必要とする encoding / schema / HTTP、認証とOrigin/Host検査は通信層に閉じ、表示型はJSONや特定transportに依存させない。AppState全体のserializationは禁止する。
- WebUI無効時にweb向けの全件コピー・変換を常時行わない。モデル共有は余分な投影を作る意味ではなく、両UIが同じ型を読むことを指す。更新配信に必要な差分/複製は後続設計で必要性、上限、寿命を定める。

### 実装段階と確認条件 (#1569, #1590–#1592)

1. この変更 (#1569): 既存型、desktop利用箇所、wasm制約と責務境界を調査し、この節と decisions に記録する。旧 `web_snapshot` wire DTO / serde依存およびsnapshot専用ログ分類は採用しない。
2. #1590: model/app表示モデルと表示ロジックを必要最小限に整理し、Desktop UIで共通型を実際に使う。型のlayout / messageサイズ、desktopの再描画・ログ経路を既存基準と比較する。
3. #1591: 現行GPUI pinの実測を踏まえてbrowser entry/backend/toolchainを整える。model/appのwasm checkだけをWebUI実装完了の証拠としない。
4. #1592: wasm WebUIがdesktopと同じ表示型および共有表示ロジックを使う箇所をコードとテストで示す。初期ロードとリアルタイム更新の両方を同じ型で検証する。

完了レビューでは、desktopとWebUIそれぞれの共通型・表示ロジックの使用箇所、AppState/host専用型を通信境界へ露出しないこと、wasm browser entryから実表示までの検証、無効時の余分な複製がないこと、protocol adapterがIRC型を表示層へ漏らさないことを確認する。性能影響があるログ・イベント経路は `spec/performance.md` の比較基準に従う。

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
