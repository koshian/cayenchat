# CayenChat

[English README](README.md)

Rust と GPUI で作った、macOS・Windows・Linux 向けのコンパクトなネイティブ IRC クライアントです。FreeBSD x86_64 向けのバイナリも配布していますが、実機での動作はまだ確認できていません([FreeBSD](#freebsd) を参照)。

- 複数サーバーへの同時接続（サーバーごとにニックネーム、自動参加チャンネル、TLS、SASL を設定）
- UTF-8、ISO-2022-JP、Shift_JIS、EUC-JP に対応
- パスワードは OS の資格情報ストアに保存
- 自分の画像ホスティングアカウント（ImgBB）経由で画像を共有
- 日本語・英語 UI

![Linux 版の CayenChat：アバターと画像プレビューのあるチャンネルのログ、メンバー一覧、チャンネル一覧](assets/screenshots/cayenchat-ja.png)

| アイコンなし | 令和モード |
|---|---|
| ![アバターを表示しない CayenChat](assets/screenshots/cayenchat-ja-noicon.png) | ![アバターが2行にまたがる令和モードの CayenChat](assets/screenshots/cayenchat-ja-reiwa.png) |

画面はチャンネルツリー、チャンネルログ、全体ログ、メンバーリストの4つのペインでできています。

![CayenChat の4つのペインの名称：チャンネルログ、全体ログ、メンバーリスト、チャンネルツリー](assets/screenshots/cayenchat-ja-parts.png)

## ビルドと起動

Rust 1.88 以降が必要です。

```sh
cargo run --locked -p cayenchat-ui
```

macOS では開発用の `.app` バンドルも作れます。

```sh
sh scripts/bundle-macos.sh
open target/CayenChat.app
```

プラットフォームごとの前提条件と確認手順は[開発要件](spec/development.md)を参照してください。

## 使い方

起動時に開く設定ウィンドウ（`Cmd+,` / `Ctrl+,`）でサーバーを追加し、**接続**を押します。[キーボードショートカットと IRC コマンド](SHORTCUTS.ja.md)も参照してください。

## Windows

リリースには `cayenchat-<version>-windows-x86_64.zip` と `cayenchat-<version>-windows-arm64.zip` があります。ZIP の中身をすべて展開して `cayenchat.exe` を実行してください。`locales/` と `webui/` は `cayenchat.exe` と同じ場所に置いたままにします。

実行には Microsoft Visual C++ ランタイム(`VCRUNTIME140.dll`、`MSVCP140.dll`。x64 版は `VCRUNTIME140_1.dll` も)が必要です。Windows に含まれていないことがあり、無い場合は DLL が見つからないというメッセージが出て起動できません。お使いのアーキテクチャ(x64 または ARM64)向けの最新の「Microsoft Visual C++ 再頒布可能パッケージ」を [Microsoft の配布ページ](https://learn.microsoft.com/ja-jp/cpp/windows/latest-supported-vc-redist)から入れてください。古いランタイムが入っていると動かないことがあるので、同じ方法で更新します。

WinGet パッケージ(`Koshian.CayenChat`。ランタイムも一緒に導入します)は準備中で、まだ公開していません。[scripts/winget](scripts/winget/README.md)を参照してください。

## FreeBSD

正式リリースには `cayenchat-<version>-freebsd14-x86_64.pkg` と `cayenchat-<version>-freebsd15-x86_64.pkg` があります(ベータは `cayenchat-freebsd14-x86_64.pkg` と `cayenchat-freebsd15-x86_64.pkg`)。FreeBSD 14 向けに 14.4 でビルドした同じバイナリを、系列ごとにパッケージにしたものです。パッケージ作成のワークフローで、14.4 と 15.1 の VM へのインストールと引数の解析までは確かめますが、実機で動くことは確認できていません。試した結果を Issue で知らせてください。X11 でだけ動きます。

お使いの FreeBSD の版に合ったファイルをダウンロードし、root でインストールします。必要なライブラリは `pkg` が入れます。このほかに GPU に合った Vulkan ドライバーが必要です。

```sh
pkg install ./cayenchat-<version>-freebsd14-x86_64.pkg
```

新しいファイルを同じようにインストールすると更新され、`pkg delete cayenchat` で削除できます。設定とログは残ります。`libheif`(アップロード時の HEIC の変換)と、下のファイル選択画面は任意です。Test Build はパッケージ名が `cayenchat-test` で、`cayenchat` と同時には入れられません。

## Cayenslate

Cayenslate は CayenChat の翻訳機能を単独のプログラムにしたもので、リリースも別です。タグは `cayenslate-v<version>`（CayenChat は `v<version>`）、ファイルは `cayenslate-<version>-linux-x86_64.deb`、`-windows-x86_64.zip`、`-windows-arm64.zip`、`-macos-arm64.zip`（`Cayenslate.app`）、`-freebsd14-x86_64.pkg`、`-freebsd15-x86_64.pkg` です。[Cayenslate のリリース一覧](https://github.com/koshian/cayenchat/releases?q=cayenslate)から取得できます。そこにある `cayenslate-beta` は、多くて1日1回更新される試験版です。バージョンと設定は独立していて、CayenChat と並べてインストール・更新・削除でき、共有するのは翻訳デーモンのソケットとダウンロードしたモデルだけです。独自アイコン、About 画面、アプリ内のバージョン表示はまだありません。サードパーティのライセンス通知はパッケージに含まれます。Linux・Windows・FreeBSD の x86_64 のパッケージは、Vulkan で NVIDIA・AMD・Intel の GPU でも翻訳できます。設定で GPU を選び（既定は CPU）、GPU のドライバーを用意してください。Windows ARM64 は CPU、macOS は Metal を使います。ベンダー専用の GPU モジュール（Linux x86_64 の AMD ROCm/HIP と NVIDIA CUDA、実機未確認）は別の追加パッケージです。対応表と導入・削除の方法は[GPU 追加パッケージの案内](CAYENSLATE_GPU_ADDONS.ja.md)を参照してください。Cayenslate のリリースは「Latest」にならず、Latest は CayenChat のままです。詳しくは[Cayenslate のパッケージとリリース](spec/development.md)を参照してください。

CayenChat のパッケージには翻訳エンジンは入っていません。CayenChat の実験的な翻訳を使うには、Cayenslate をインストールして一度起動してください。

FreeBSD では、お使いの版に合ったファイルを root で `pkg install ./cayenslate-<version>-freebsd14-x86_64.pkg` のようにインストールします(`pkg delete cayenslate` で削除)。CayenChat を入れている場合は、先に CayenChat を更新してください。古い CayenChat の FreeBSD パッケージも `/usr/local/bin/cayenslate` を持っています。今後 `cayenslate` は Cayenslate だけのコマンドです(CayenChat では `cayenchat translate`)。Test Build はパッケージ名が `cayenslate-test` で、`cayenslate` と同時には入れられません。画面には X11 と Vulkan ドライバーが必要ですが、コマンドは GPU を選ばなければどちらも不要です。

CI では FreeBSD 14.4 と 15.1 の VM でインストールと起動を確認しています。FreeBSD 15.2-RELEASE の Radeon R9 280X（VRAM 3 GB）搭載機では、Cayenslate ベータ版（`aa17b49`）を使って [Vulkan で翻訳できたとの報告](https://github.com/koshian/cayenchat/issues/2096) があります。画面の表示や操作、ほかの GPU やドライバーでの動作報告も [Issue](https://github.com/koshian/cayenchat/issues) で受け付けています。

macOS と Windows では、設定の「他のアプリ」で「ほかのアプリから翻訳」に続けて「Cayenslate を起動していないときも有効にする」をオンにすると、Cayenslate を閉じた後とログイン時も小さなヘルパーだけが監視を続けます（初期状態はオフ）。解除するには同じスイッチをオフにします。Cayenslate の削除・移動の前（Windows では更新の前も）にオフにしてください。macOS では、ダウンロードした Cayenslate をアプリケーションフォルダーなどへ移動してからオンにしてください。削除した後で気づいた場合、macOS では `~/Library/LaunchAgents/com.cayenchat.cayenslate.copy-helper.plist` を削除し、Windows ではレジストリの `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` にある `Cayenslate` を削除します。

## Linux・FreeBSD のファイル選択画面

ファイルやフォルダー、保存先を選ぶときに OS のファイル選択画面を使うには、次の3つが必要です。

- D-Bus のセッションバス
- XDG Desktop Portal(`xdg-desktop-portal`)
- ファイル選択に対応した portal のバックエンド(`xdg-desktop-portal-gtk`、`-gnome`、`-kde`、`-lxqt` など。`xdg-desktop-portal-wlr` だけでは対応しません)

GNOME や KDE では通常そろっています。軽量なウィンドウマネージャーでは、パッケージを入れるだけでなく、セッションバスの起動(たとえば `dbus-run-session` からウィンドウマネージャーを起動する)が必要な場合があります。`.deb` は portal とバックエンドを推奨パッケージにしています。

選択画面を開けなかった場合は、パスを直接入力するダイアログが開きます。ただし、バックエンドが失敗した場合はキャンセル扱いになり、何も表示されないことがあります([#1344](https://github.com/koshian/cayenchat/issues/1344))。

## ヒント

- **Tiarra 経由や ISO-2022-JP のサーバーでアバターを見てもらう(ピアアバター)。** KVIrc の「アバターあり」の目印は ISO-2022-JP では壊れるため、ISO-2022-JP のサーバーでは、代わりに他のクライアントに表示されない見えない目印(制御コード)を実名の先頭に自動で付けます(次の接続から反映)。切り替えるスイッチはありません。この目印を見かけた CayenChat があなたのアバターを問い合わせます。KVIrc はこの目印を認識しません。
  bouncer(Tiarra、soju など)経由では、サーバーの文字コードに関係なく、CayenChat が付ける目印(UTF-8 などでは KVIrc の目印、ISO-2022-JP では見えない目印)はサーバーに届きません。サーバーに送る実名が bouncer の設定のものだからです。bouncer のそのネットワークの実名に、そのネットワークの文字コードに合った目印を書く必要があります。書き方は Wiki の [Bouncer setup](https://github.com/koshian/cayenchat/wiki/Bouncer-setup) を参照してください。[D025](spec/decisions.md) と [D057](spec/decisions.md) を参照してください。

## WebUI

配布版では「設定」→「Experimental」→「WebUI」で「ローカル WebUI を有効にする」をオンにし、「ブラウザで開く」を押すと、接続中の会話を閲覧できます。発言や設定変更はできません。デスクトップ版だけで使えます。

既定では無効です。有効にすると IPv4・IPv6 のループバックで待ち受けます。認証がないため、同じコンピューターでポートに接続できる他のユーザーやプログラムも会話を読めます。

## ヘッドレス実行

`cayenchatd` はデスクトップなしで CayenChat を常駐させ、会話ログを保存して閲覧専用の WebUI を配信します (NAS や VPS 向け)。[ヘッドレス実行](HEADLESS.ja.md)を参照してください。

[Ruby 製ターミナルクライアント](examples/ruby/README.md)は、`ffi` gem を通じて同じ Rust コアを使う対話型のサンプルです。ソースからビルドして試せます。

## 会話ログ

会話のファイル保存は初期値でオフです。「アプリケーション」設定で、チャンネルの会話と、別に個人宛ての会話(こちらもあなたのディスクに残ります)をオンにし、保存先フォルダー(初期値はデータディレクトリの `CayenChat/logs`)を選びます。CayenChat は会話ごと・日ごとに UTF-8 のテキストへ追記します(`<フォルダー>/<サーバー>/channels/<チャンネル>/<日付>.log`、`<フォルダー>/<サーバー>/private/<nick>/<日付>.log`)。各行は `時刻`・`種類`(`msg`、`action`、`notice`、`join`、`part`、`quit`、`nick`、`kick`、`topic`、`mode`)・`nick`・`本文` をタブで区切ります。モード変更のうち保存するのはオペレーター権限とボイス権限の変更(`+o nick`)だけで、キーやban、その他のモードは保存しません。パスワード、サーバーのログ、サーバーから取得した履歴は保存しません。オフにすると書き込みを止め、ファイルは残します。形式は [D044](spec/decisions.md) にあります。

## UI 文言のカスタマイズ

CayenChat は、同梱の `locales/ja.json` と `locales/en.json` を実行時に読み込みます。これらのファイルを編集すると、UI の文言をローカルで変更（上書き）できます。外部ファイルが見つからない場合は、実行ファイルに埋め込まれたカタログを使います。

## ドキュメント

[GPUI の不具合修正と機能拡張の一覧（英語）](vendor/README.md#gpui-downstream-fixes-and-extensions)から、キー操作、IME、クリップボード、ウィンドウ表示などの症状別に、GPUI・GPUI Kit・XIM に適用しているパッチの詳細を参照できます。

[`spec/`](spec/) 以下の仕様書が基準です。まず[アーキテクチャ](spec/architecture.md)と[機能の実装状況](spec/feature-parity.md)を参照してください。テストの実行とカバレッジの確認は[テストの方法](HOW_TO_TEST.ja.md)を参照してください。Linux・macOS・Windowsでのスクリーンショット再撮影手順は[撮影ガイド](scripts/screenshots/README.ja.md)にまとめています。

## プライバシー

CayenChat にはアカウント制度、広告、アクセス解析、テレメトリはありません。端末内に留まるデータと、設定したサーバーやサービスへ送信されるデータについては[プライバシーポリシー](PRIVACY.ja.md)を参照してください。

## ライセンス

- [GPUI に依存しないコアのクレート](spec/architecture.md#license-boundary-d042) は [Mozilla Public License 2.0](licenses/MPL-2.0.txt) です。誰でもこれを使って独自のユーザーインターフェースを作り、公開できます。`crates/headless` の Rust FFI サンプルと、[Ruby のバインディング、端末クライアント、テスト](examples/ruby/)（`*.rb`）にも MPL-2.0 が適用されます。
- WebUI を含む GPUI アプリと共通部品は [GPL バージョン 3 のみ](LICENSE) です。個別のライセンス指定がない他のファイルも同様です。`crates/ui-common/src/input/text_input.rs` の GPUI 由来のコードには Apache-2.0 の告知が残されています。
- vendor したクレートと外部の依存には、それぞれのライセンスが適用されます（[告知](THIRD_PARTY_NOTICES.md)）。

ソースコードは <https://github.com/koshian/cayenchat> で入手できます。0.9.x までのリリースは GPL バージョン 3 のみで公開されました。貢献のライセンスについては [CONTRIBUTING](CONTRIBUTING.md) を参照してください。
