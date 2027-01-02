# CayenChat Privacy Policy

[Japanese](PRIVACY.ja.md)

Last updated: 2027-01-01

CayenChat is a desktop IRC client. Its developer does not operate a
CayenChat account system or a CayenChat server, and CayenChat contains no
advertising, analytics, telemetry, or crash-reporting component. The
developer does not collect, receive, or sell personal information from the
application.

## Data kept on your device

CayenChat stores the following on your own device, under your control:

- Settings, including the IRC servers, nicknames, and channels you configure.
- Passwords, SASL credentials, and API keys. These are kept in the
  operating system's credential store where one is available. If you
  explicitly choose local-file storage instead (it is never chosen
  silently), they are kept unencrypted in a `credentials.json` file in
  CayenChat's configuration directory; on Unix that file is readable only
  by your user account (mode `0600`).
- Conversation logs, only if you turn log saving on (it is off by default).
  Passwords are never written to the logs.
- Downloaded translation models and cached images, if you use those features.

Deleting the application may leave settings and logs behind; remove the
application's data directory and its entries in the OS credential store to
delete them. If you chose local-file credential storage, delete the
`credentials.json` file in the configuration directory as well.

## Data sent over the network

CayenChat connects only to endpoints you configure or invoke:

- **IRC servers and bouncers you configure.** Your nickname, real name,
  account credentials, channel joins, and the messages you send are
  transmitted to those servers, as with any IRC client. What a server
  records or shares is governed by that server's operator and policies.
- **Image and file hosting you configure.** If you use the image-sharing or
  file-upload features, the file you choose is uploaded to the hosting
  service you configured (for example, your own ImgBB account or an IRC
  server's FILEHOST service), using your own account credentials where the
  service requires them. Uploads happen only when you invoke them.
- **Image previews and avatars.** When a conversation contains an image link
  or another user publishes an avatar, CayenChat may fetch that image from
  the host named in the link. As with any web request, that host sees your
  IP address and the requested URL.
- **Translation.** CayenChat's experimental translation runs locally through
  Cayenslate and its downloaded models, so the text stays on your device.
  If you instead configure an external OpenAI-compatible translation
  server, the text you translate is sent to that server, under that
  operator's policies. Model downloads are fetched from the download source
  shown in the application when you start them.

The optional local WebUI is off by default. When you enable it, it listens
on the loopback addresses of your own computer and serves your conversations
to programs that can reach that port on the same computer.

## Contact

Questions about this policy can be raised in the issue tracker:
<https://github.com/koshian/cayenchat/issues>

Changes to this policy will be published in this file in the CayenChat
repository.
