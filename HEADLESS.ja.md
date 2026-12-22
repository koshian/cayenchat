# ヘッドレス実行 (`cayenchatd`)

[English](HEADLESS.md)

`cayenchatd` は、デスクトップ環境なしで CayenChat を常駐させるプログラムです。
「起動時に接続」にしたサーバーへ接続し、会話ログを保存し、閲覧専用の WebUI
を配信します。ブラウザを閉じても、終了させるまで接続とログ保存は続きます。
IRC bouncer ではないので、他の IRC クライアントはここへ接続できません。
WebUI からの発言や設定変更もできません。

## 対応する構成と入手

配布しているのは Linux x86_64 の
`cayenchat-<バージョン>-headless-linux-x86_64.tar.gz` です (glibc 2.35 以降:
Debian 12、Ubuntu 22.04 以降など)。展開してできる `cayenchatd` と `webui/`
は同じディレクトリに置いたまま使います。

```sh
mkdir -p ~/cayenchat-headless
tar -xzf cayenchat-*-headless-linux-x86_64.tar.gz -C ~/cayenchat-headless --strip-components=1
~/cayenchat-headless/cayenchatd --version
```

ソースから作る場合は、Rust、`wasm32-unknown-unknown` ターゲット、
`Cargo.lock` と同じバージョンの `wasm-bindgen-cli` が必要です (違う場合は
スクリプトが必要なコマンドを表示します)。

```sh
rustup target add wasm32-unknown-unknown
scripts/headless/package.sh ~/cayenchat-headless
```

## 設定

設定はデスクトップ版と同じファイルです。Linux では
`~/.config/CayenChat/settings.json` (`XDG_CONFIG_HOME` があればその下) です。
起動時に一度だけ読むので、変更後は再起動してください。`cayenchatd` はこの
ファイルを書き換えません。

デスクトップ版で設定してからこのファイルをコピーするか、次のような内容を
書きます。

```json
{
  "version": 15,
  "credential_backend": "local_file",
  "servers": [
    {
      "id": "libera",
      "display_name": "Libera",
      "host": "irc.libera.chat",
      "port": 6697,
      "use_tls": true,
      "encoding": "utf8",
      "nickname": "your-nick",
      "username": "your-user",
      "channels": "#cayenchat",
      "connect_on_startup": true
    }
  ],
  "conversation_log": { "channels": true, "private": true },
  "experimental": {
    "webui_enabled": true,
    "webui_port": 8080,
    "webui_proxy_origins": ""
  }
}
```

- 接続するのは `connect_on_startup` が `true` のサーバーだけです。
- `conversation_log` は既定で保存しない設定です。上のように有効にしてください。
- `webui_enabled` が `false` なら WebUI なしで動きます。

### パスワードと SASL の鍵

資格情報は設定ファイルではなく資格情報ストアから読みます。サーバー機には
Secret Service がないことが多いので、`credential_backend` は `local_file`
にします。ファイルは `~/.config/cayenchat/credentials.json` (小文字の
`cayenchat`) で、**暗号化されない**ため、所有者だけが読めるようにします。

デスクトップ版の設定で保存先をローカルファイルにしていれば、このファイルを
コピーできます。手で書く場合は次の形式です (`libera` はサーバーの `id`)。

```json
{
  "version": 1,
  "secrets": {
    "connection/libera/sasl-password": "password"
  }
}
```

名前は `connection/<id>/server-password`、`connection/<id>/sasl-password`、
`connection/<id>/sasl-key`、`connection/<id>/channel-key/<小文字のチャンネル名>`
です。あわせて、設定のサーバー項目に保存済みの印を付けます。

- サーバーパスワード: `"server_saved": true`
- SASL (パスワード方式): `"sasl_enabled": true`、`"sasl_username": "..."`、
  `"sasl_saved": true`。方式は既定が PLAIN で、SCRAM を使う場合は
  `"sasl_mechanism"` に `"scram_sha1"`、`"scram_sha256"`、`"scram_sha512"`
  のいずれかを指定します。
- SASL (鍵方式、ECDSA-NIST256P-CHALLENGE): `"sasl_enabled": true`、
  `"sasl_username": "..."`、
  `"sasl_mechanism": "ecdsa_nist256p_challenge"`、`"sasl_key_saved": true`。
  鍵は手で書かず、デスクトップ版で作成または読み込んで保存先をローカル
  ファイルにし、`credentials.json` をコピーしてください。

```sh
chmod 600 ~/.config/cayenchat/credentials.json
```

## 起動と停止

```sh
~/cayenchat-headless/cayenchatd
```

前面で動き、状態を標準エラーに出します。Ctrl+C、`kill` (SIGTERM)、SIGHUP
で終了します。終了時は各サーバーに QUIT を送り、ログを書き終えます。
WebUI のファイルを別の場所に置く場合は `--webui-assets DIR` で指定します。

systemd で常駐させるには、同梱の `cayenchatd.service`
(`ExecStart` は `~/cayenchat-headless` に展開した場合のパス) を使います。

```sh
mkdir -p ~/.config/systemd/user
cp ~/cayenchat-headless/cayenchatd.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now cayenchatd
loginctl enable-linger "$USER"   # ログアウト後も動かし続ける
systemctl --user stop cayenchatd # 停止
```

パスワードの誤りなどでサーバーに拒否された場合は再接続しません。設定を直して
再起動してください。同じ設定で CayenChat のデスクトップ版と同時に動かさないで
ください (同じニックネームで二重に接続し、ログの書き込みも競合します)。

## WebUI を開く

WebUI は IPv4・IPv6 のループバックだけで待ち受け、**認証はありません**。同じコンピューターの
他のプロセスやユーザーは会話を読めます。

手元のブラウザから VPS/NAS の WebUI を開くには SSH で転送します。ポート番号は
両側で同じにし、`http://localhost:<port>/` で開きます。

```sh
ssh -N -L 8080:127.0.0.1:8080 user@server
# ブラウザで http://localhost:8080/
```

### reverse proxy

公開する場合は、同じホストの reverse proxy で HTTPS と認証を必ず付けます。
`webui_proxy_origins` には、ブラウザで開くオリジンを正確に書きます (例:
`"https://chat.example.net"`)。WebUI はサイトの直下 (`/`) に置く必要があり、
サブパスには置けません。proxy は `Host` をそのまま渡し、更新ストリームを
バッファしないようにします。nginx の例:

```nginx
server {
    listen 443 ssl;
    server_name chat.example.net;
    ssl_certificate     /path/to/fullchain.pem;
    ssl_certificate_key /path/to/privkey.pem;

    auth_basic           "CayenChat";
    auth_basic_user_file /etc/nginx/cayenchat.htpasswd;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_set_header Host $http_host;
        proxy_http_version 1.1;
        proxy_buffering off;
        proxy_read_timeout 1h;
    }
}
```

proxy は `127.0.0.1` に届く必要があります。コンテナーで proxy を動かす場合は
ホストネットワークを使ってください。

## ログ

- 会話ログ: 既定は `~/.local/share/CayenChat/logs/` (`XDG_DATA_HOME` があれば
  その下)。`conversation_log.directory` で変更できます。
  `<ネットワーク>/channels/<チャンネル>/<日付>.log` のように分かれます。
  `tail -f` などで確認できます。
- 動作ログ (接続、切断、エラー): 標準エラー。systemd では
  `journalctl --user -u cayenchatd -f` で確認します。起動時に、読んだ設定
  ファイル、会話ログの場所、WebUI のアドレスを出します。
