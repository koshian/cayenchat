# Headless operation (`cayenchatd`)

[日本語](HEADLESS.ja.md)

`cayenchatd` keeps CayenChat running without a desktop. It connects the
servers marked to connect on startup, writes the conversation logs and serves
the read-only WebUI. Closing the browser changes nothing: connections and
logging go on until the program is stopped. It is not an IRC bouncer (no other
IRC client can connect to it), and the WebUI cannot send messages or change
settings.

## Supported setup and download

The published build is for Linux x86_64,
`cayenchat-<version>-headless-linux-x86_64.tar.gz` (glibc 2.35 or later: Debian
12, Ubuntu 22.04 or later, and so on). Keep `cayenchatd` and `webui/` in the
same directory.

```sh
mkdir -p ~/cayenchat-headless
tar -xzf cayenchat-*-headless-linux-x86_64.tar.gz -C ~/cayenchat-headless --strip-components=1
~/cayenchat-headless/cayenchatd --version
```

Building from source needs Rust, the `wasm32-unknown-unknown` target and the
`wasm-bindgen-cli` of the version in `Cargo.lock` (the script prints the
command when it differs).

```sh
rustup target add wasm32-unknown-unknown
scripts/headless/package.sh ~/cayenchat-headless
```

## Settings

The settings file is the desktop app's: on Linux
`~/.config/CayenChat/settings.json` (under `XDG_CONFIG_HOME` when set). It is
read once at startup, so restart after a change. `cayenchatd` never writes it.

Either copy the file made with the desktop app, or write one like this:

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

- Only servers with `connect_on_startup` set to `true` are connected.
- Conversation logs are off by default; enable them as above.
- With `webui_enabled` set to `false` it runs without the WebUI.

### Passwords and SASL keys

Secrets are read from the credential store, not from the settings. A server
usually has no Secret Service, so use `"credential_backend": "local_file"`.
The file is `~/.config/cayenchat/credentials.json` (lowercase `cayenchat`). It
is **not encrypted**; make it readable by its owner only.

If the desktop app already keeps passwords in the local file, copy that file.
To write it by hand (`libera` is the server's `id`):

```json
{
  "version": 1,
  "secrets": {
    "connection/libera/sasl-password": "password"
  }
}
```

The names are `connection/<id>/server-password`,
`connection/<id>/sasl-password`, `connection/<id>/sasl-key` and
`connection/<id>/channel-key/<channel name in lowercase>`. Also note in the
server's settings what is saved:

- Server password: `"server_saved": true`.
- SASL with a password: `"sasl_enabled": true`, `"sasl_username": "..."` and
  `"sasl_saved": true`. The mechanism is PLAIN by default; for SCRAM set
  `"sasl_mechanism"` to `"scram_sha1"`, `"scram_sha256"` or `"scram_sha512"`.
- SASL with a key (ECDSA-NIST256P-CHALLENGE): `"sasl_enabled": true`,
  `"sasl_username": "..."`,
  `"sasl_mechanism": "ecdsa_nist256p_challenge"` and `"sasl_key_saved": true`.
  Do not write the key by hand: create or import it in the desktop app with the
  local file as the store, and copy `credentials.json`.

```sh
chmod 600 ~/.config/cayenchat/credentials.json
```

## Starting and stopping

```sh
~/cayenchat-headless/cayenchatd
```

It runs in the foreground and reports its state on standard error. Ctrl+C,
`kill` (SIGTERM) or SIGHUP ends it: it sends QUIT to each server and finishes
writing the logs. Use `--webui-assets DIR` if the WebUI files are elsewhere.

To keep it running with systemd, use the included `cayenchatd.service` (its
`ExecStart` expects the files in `~/cayenchat-headless`):

```sh
mkdir -p ~/.config/systemd/user
cp ~/cayenchat-headless/cayenchatd.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now cayenchatd
loginctl enable-linger "$USER"   # keep it running after logout
systemctl --user stop cayenchatd # stop
```

A connection the server refuses (a wrong password, for example) is not retried;
fix the settings and restart. Do not run it together with the desktop app on the
same settings: both would connect with the same nickname and write the same
logs.

## Opening the WebUI

The WebUI listens on the IPv4 and IPv6 loopback addresses only and has **no authentication**: other
processes and users of the same computer can read the conversations.

To open a VPS/NAS's WebUI in your own browser, forward the port over SSH, with
the same port number on both sides, and open `http://localhost:<port>/`:

```sh
ssh -N -L 8080:127.0.0.1:8080 user@server
# then open http://localhost:8080/
```

### Reverse proxy

To publish it, always add HTTPS and authentication in a reverse proxy on the
same host. Set `webui_proxy_origins` to exactly the origin the browser opens
(for example `"https://chat.example.net"`). The WebUI must be at the root of
the site (`/`), not under a sub-path. The proxy must pass `Host` on and must
not buffer the update stream. With nginx:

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

The proxy must reach `127.0.0.1`; run a containerized proxy with host
networking.

## Logs

- Conversation logs: by default `~/.local/share/CayenChat/logs/` (under
  `XDG_DATA_HOME` when set); `conversation_log.directory` changes it. Files are
  `<network>/channels/<channel>/<date>.log`, readable with `tail -f`.
- What the program does (connections, disconnections, errors): standard error,
  or `journalctl --user -u cayenchatd -f` under systemd. At startup it prints
  the settings file it read, the log directory and the WebUI address.
