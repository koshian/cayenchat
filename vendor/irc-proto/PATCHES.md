# Patches to irc-proto 1.1.0

Base: the published `irc-proto` 1.1.0, added unchanged in commit `dd97b60d`, so
`git diff dd97b60d -- vendor/irc-proto` shows every local change.

Most of these change no API, so check every section against upstream before
switching back. The tests named under each are in this copy (`src/...`, run
with `cargo test -p irc-proto`) and would go away with it; the `irc-core` tests
(`cargo test -p cayenchat-irc-core`) stay and run against whichever crate is used.

## Line length limit

`LineCodec` rejects a received line over `MAX_LINE_BYTES` (16 KiB), with or
without its newline; upstream buffers a line without limit.

Tests: the `line.rs` tests about the limit (`a_line_up_to_the_limit_is_decoded`
to `a_long_line_after_a_normal_one_is_an_error`).

## Tag section limit

A received message whose tag section is longer than `message::MAX_TAG_BYTES`
(8,191 bytes, measured as received) is parsed without tags. irc-core uses the
constant.

Tests: `message.rs`, `oversized_tag_section_is_dropped_by_wire_length`.

## Lines with CR, LF or NUL are dropped (#554)

`LineCodec::encode` drops a line holding CR, LF or NUL besides the final
`\r\n`, so no line, automatic replies such as PONG included, can inject a
command. `IrcCodec` passes the whole line to it; upstream cut the line at the
first break and sent the first part. `line::is_single_line` is public so that
irc-core's transcript uses the same check (#573).

Tests: `line.rs`, `a_line_with_cr_lf_or_nul_is_not_written`; irc-core,
`a_line_with_a_line_break_or_nul_never_reaches_the_socket` and
`has_line_break_matches_the_codec_gate`.

## `encoding_rs` instead of `encoding`

The `encoding` feature uses `encoding_rs` instead of the unmaintained
`encoding` crate (RUSTSEC-2021-0153). Malformed received bytes become U+FFFD,
characters the encoding cannot hold are written as numeric character
references, and `LineCodec::new` refuses labels whose encoder writes another
encoding (UTF-16, "replacement").

Tests: `line.rs`,
`japanese_legacy_encodings_round_trip_and_bad_bytes_are_replaced`;
`charsets.rs`, `unrepresentable_text_is_reported`.

## Per-target encodings (#396)

`charsets::BodyCharsets`, given with `LineCodec::with_charsets` or
`IrcCodec::with_charsets`, converts the text of a `PRIVMSG`/`NOTICE` to a given
target with another encoding than the rest of the line (per-channel
`/charset`). `take_pin` keeps the encoding a queued line was accepted with, or
skips the line, and `refused_line` reports a line dropped for CR, LF or NUL.

Tests: `charsets.rs`,
`only_the_text_of_a_message_to_a_known_target_changes_encoding`,
`the_target_keeps_the_connection_encoding_and_tags_are_left_alone` and
`other_lines_and_commands_are_not_split`; `line.rs`,
`a_pinned_line_is_written_with_its_pinned_encoding`; the tests in irc-core's
`charsets.rs`.

## Japanese text (D085, D108)

- ISO-2022-JP writes half-width katakana as they are (#913). The former label
  `7bit-jis` (`charsets::LEGACY_KEEP_KANA_LABEL`) is still read.
- ISO-2022-JP decoding also reads raw 8-bit and SO/SI-shifted half-width
  katakana.
- ISO-2022-JP returns to ASCII before the line end and before the space after a
  name or target, so a name is the same bytes in every command as in its `JOIN`.
- Free text in ISO-2022-JP, Shift_JIS and EUC-JP writes the wave dash and
  similar characters as nkf does, except in names, messages to credential
  services (`charsets::is_credential_target`, which irc-core re-exports) and
  CTCP other than ACTION (#1253).

Tests: `charsets.rs`, among them `half_width_katakana_are_kept_in_runs`,
`raw_katakana_outside_a_designation_is_half_width`,
`shifted_katakana_between_so_and_si`,
`a_line_ending_in_kanji_returns_to_ascii_before_the_line_end`,
`a_name_in_roman_is_the_same_bytes_in_every_command_as_in_its_join`,
`each_target_of_a_message_to_a_list_is_the_same_bytes_as_in_its_join`,
`japanese_text_is_written_as_nkf_writes_it`,
`replacements_apply_to_free_text_on_every_path_but_never_to_names` and
`service_secrets_and_other_ctcp_texts_keep_their_characters`.

## Surplus `MODE` arguments are kept (#1462)

`parse_modes` keeps the arguments left over by its fixed table as
`Mode::Extra`, in order; upstream dropped them. irc-core pairs them by the
server's `CHANMODES` and `PREFIX`.

Tests: irc-core, `mode_lines_keep_the_received_structure`,
`privilege_changes_pair_arguments_with_their_modes`,
`privilege_changes_follow_the_announced_chanmodes_and_prefix` and
`surplus_mode_argument_keeps_renamed_role`.

## Unsigned and user `MODE` arguments (#1819)

A mode written without a sign takes no argument, so every word stays as
`Mode::Extra` (upstream consumed and lost it). Writing a user `MODE` back
includes its arguments (a server notice mask, `+s +cF`). Channel keys still
have to stay hidden in such a line (irc-core).

Tests: `mode.rs`, `arguments_survive_writing_back`; irc-core,
`channel_keys_stay_out_of_the_transcript_and_mode_activity`.

## The `:` of a last `MODE` argument (#1820)

Writing a channel or user `MODE` back keeps the `:` a last argument needs: one
that starts with `:`, is empty or holds a space, such as a key `:dummy`.

Tests: `mode.rs`, `trailing_argument_keeps_its_colon`.

## No parameter limit for `MODE` (#1820)

The parser splits every `MODE` word into its own argument; upstream's limit of
14 joined the last words into one, which would then be written with a `:`.

Tests: `mode.rs`, the last line of `trailing_argument_keeps_its_colon`.
