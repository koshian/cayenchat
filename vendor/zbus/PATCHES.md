# Patches to zbus 5.19.0

Base: the published `zbus` 5.19.0 (MIT, `LICENSE`), added unchanged in the
commit "Vendor zbus 5.19.0 unchanged", so `git diff <that commit> -- vendor/zbus`
shows every local change. Not copied: tests, benches, examples and the upstream
`Cargo.lock`. `Cargo.toml` loses their targets and the dev-dependencies.

It is here because of
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724): the fix
is only in zbus 6.9.0 and later, while GPUI's accessibility and portal crates,
`keyring` and `notify-rust` require zbus 5.

## Unknown header fields and flags are ignored

A message with a header field code or a flag bit that zbus does not know stopped
the connection from reading. Both are now ignored, as the D-Bus specification
says (field code 0 stays an error). Upstream:
[zbus#2251](https://github.com/z-galaxy/zbus/pull/2251) for fields; 6.0 already
ignores unknown flags. The value of an unknown field is skipped with
`IgnoredAny`, never built: a `zvariant::Value` array takes many times the memory
of its data.

Test: `crates/storage/tests/zbus_header.rs`.
