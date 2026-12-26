# Patches to zed-xim 0.4.0-zed

Base: the published `zed-xim` 0.4.0-zed.

## COMPOUND_TEXT decoding

`ctext.rs` decodes the text of commits, preedit and IC reset replies
leniently; upstream panics on what it cannot decode (Mozc via IBus).

An unsupported character becomes exactly one U+FFFD, a two-byte one included.
XIM counts `chg_first`, `chg_length`, the caret and the feedbacks of a preedit
in characters, so a decoder that drops or merges them, or replaces a whole
string with one, moves later edits and highlights to the wrong place. Not
panicking is not enough when switching back.

Tests: `ctext.rs`, `unsupported_character_preserves_compound_text_character_offset`,
`unsupported_single_byte_set_preserves_following_characters`,
`ibus_mozc_gb2312_designation` and `malformed_input_does_not_panic`.

## Input style selection

`style.rs` (`choose_input_style`) picks the XIM input style from those the
server offers.

## Bounded data property atoms

`property.rs` cycles through 21 `_XIM_DATA_N` names. IBus' IMdkit corrupts its
heap past 22 distinct atoms. Both `x11rb.rs` and `xlib.rs` (#1363) use these
names and let the sequence number wrap; upstream created an atom per send and
panicked in a debug build when the number overflowed. A test in
`xlib/tests.rs` sends past that point through a real X server.

## Request logs give only the name (#1361)

Upstream logged whole requests at trace level (`client.rs` received, `x11rb.rs`
sent) and in the "Unknown request" warning. They carry the text being composed
and committed and the forwarded key events, so only the request name is logged.
The unused `xlib.rs` client and the server are unchanged.

## Long messages are sent through a property (#1355)

A client message holds 20 bytes. Upstream sent a longer message shorter than
the server's `TRANSPORT_MAX` to `todo!("multi-CM")`, which panicked.
`client_message_data` (`property.rs`, used by `x11rb.rs` and `xlib.rs`) sends
every message over 20 bytes through a property, whatever `TRANSPORT_MAX` is.
A test in `x11rb/tests.rs` sends such a request through a real X server.

## One message per `_XIM_PROTOCOL` client message (#1354)

A sender appends long messages to a property and reuses its name, so the
property can hold several. Upstream read `length` 32-bit units (four times the
message), deleted what it read and parsed only the first message, so the next
client message found nothing (`Invalid reply from server`).
`take_property_message` (`x11rb.rs`, client and server) reads and deletes the
whole property, parses the first `length` bytes and puts the rest back with
`PropModePrepend`. An empty or short property is skipped with a warning
instead of an error. The unused `xlib.rs` client is unchanged.

A property is read up to 1 MiB, or less if one request cannot carry that back.
A longer one is deleted with a warning, together with any messages in it. A
client message announcing 0 bytes or more than that limit is skipped without
touching the property.

`Feedback::Underline` in `server.rs` is spelled `Feedback::UNDERLINE`, as in
the locked `xim-parser`, so that the `x11rb-server` feature compiles for the
tests (`x11rb/tests.rs`, run with `scripts/test-zed-xim.sh`).

## Failed attempts leave no window and do not stick (#1358)

`X11rbClient::init` made its `InputOnly` window before looking for the server
and never destroyed it, and a server listed in `XIM_SERVERS` without a selection
owner (it had exited) was accepted; the `SelectionNotify` that reports a failed
conversion (`property` `None`) was ignored, so the half-made client waited for
ever. Now `init` fails with `NoXimServer` when there is no owner and makes the
window only after that. `Drop` destroys the window, and a `SelectionNotify`
with property `None` is `NoXimServer`. Tests in `x11rb/tests.rs`.

## `XIM_ERROR` keeps its ids (CayenChat #1369)

Upstream turned `XIM_ERROR` into `ClientError::XimError(code, detail)` and
dropped the IM id, the IC id and the flag that says which of them is valid, so
a client could not tell which request was refused. `ClientError::XimError` is
now a struct variant with `input_method_id`, `input_context_id`, `flag`,
`code` and `detail`; `Display` names the ids too. A test in `client.rs`
checks the conversion.
