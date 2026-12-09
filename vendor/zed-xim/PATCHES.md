# Patches to zed-xim 0.4.0-zed

Base: the published `zed-xim` 0.4.0-zed.

## COMPOUND_TEXT decoding

`ctext.rs` decodes the text of commits and preedit leniently; upstream panics
on what it cannot decode (Mozc via IBus).

## Input style selection

`style.rs` (`choose_input_style`) picks the XIM input style from those the
server offers.

## Bounded data property atoms

`property.rs` cycles through 21 `_XIM_DATA_N` names. IBus' IMdkit corrupts its
heap past 22 distinct atoms.

## Long messages are sent through a property (#1355)

A client message holds 20 bytes. Upstream sent a longer message shorter than
the server's `TRANSPORT_MAX` to `todo!("multi-CM")`, which panicked.
`client_message_data` (`property.rs`, used by `x11rb.rs` and `xlib.rs`) sends
every message over 20 bytes through a property, whatever `TRANSPORT_MAX` is.
A test in `x11rb.rs` sends such a request through a real X server (it is ignored
without `--include-ignored`; CI runs it under Xvfb).
