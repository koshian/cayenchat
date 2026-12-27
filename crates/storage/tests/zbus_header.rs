// SPDX-License-Identifier: MPL-2.0
//! The local patch to zbus (`vendor/zbus/PATCHES.md`, RUSTSEC-2026-0724): a
//! header with something zbus does not know must still be read, or one such
//! message cuts the app off from D-Bus.
#![cfg(any(target_os = "linux", target_os = "freebsd"))]

use zbus::message::{Flags, Header, Type};
use zbus::zvariant::{LE, serialized};

/// A little-endian signal header with the given flags byte, holding the member
/// `Ping` and one more field with the code `code` and the string "x".
fn header(flags: u8, code: u8) -> Vec<u8> {
    let mut bytes = vec![b'l', 4, flags, 1];
    bytes.extend(0u32.to_le_bytes()); // body length
    bytes.extend(1u32.to_le_bytes()); // serial
    bytes.extend(29u32.to_le_bytes()); // length of the field array
    bytes.extend([code, 1, b's', 0]);
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(b"x\0\0\0\0\0\0\0"); // ends on the next field's 8 byte boundary
    bytes.extend([3, 1, b's', 0]); // member
    bytes.extend(4u32.to_le_bytes());
    bytes.extend(b"Ping\0");
    bytes.extend([0; 3]); // the header ends on an 8 byte boundary
    bytes
}

fn read(bytes: Vec<u8>) -> zbus::zvariant::Result<(u8, Option<String>)> {
    let data = serialized::Data::new(bytes, serialized::Context::new_dbus(LE, 0));
    let (header, _): (Header<'_>, _) = data.deserialize()?;
    assert_eq!(header.message_type(), Type::Signal);
    Ok((
        header.primary().flags().bits(),
        header.member().map(ToString::to_string),
    ))
}

#[test]
fn unknown_header_fields_and_flags_are_ignored() {
    let ping = Some("Ping".to_owned());
    for code in [10, 255] {
        assert_eq!(read(header(0, code)).unwrap(), (0, ping.clone()), "{code}");
    }
    let flags = 0x80 | Flags::NoReplyExpected as u8;
    assert_eq!(
        read(header(flags, 10)).unwrap(),
        (Flags::NoReplyExpected as u8, ping)
    );
}

#[test]
fn header_field_code_zero_is_still_an_error() {
    assert!(read(header(0, 0)).is_err());
}
