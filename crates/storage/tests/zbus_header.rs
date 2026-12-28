// SPDX-License-Identifier: MPL-2.0
//! The local patch to zbus (`vendor/zbus/PATCHES.md`, RUSTSEC-2026-0724): a
//! header with something zbus does not know must still be read, or one such
//! message cuts the app off from D-Bus.
#![cfg(any(target_os = "linux", target_os = "freebsd"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use zbus::message::{Flags, Header, Type};
use zbus::zvariant::{LE, serialized};

/// Counts the bytes each thread asks for, so that tests running side by side do
/// not count each other's.
struct CountingAllocator;

thread_local!(static ALLOCATED: Cell<usize> = const { Cell::new(0) });

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// The default `realloc` and `alloc_zeroed` go through `alloc`.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.set(ALLOCATED.get() + layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

/// A little-endian signal header with the given flags byte, holding one field
/// with the code `code` and a value of the type `signature`, then the member
/// `Ping`. `value` is the encoded value, aligned as it will be after the
/// signature.
fn header(flags: u8, code: u8, signature: &str, value: &[u8]) -> Vec<u8> {
    let mut bytes = vec![b'l', 4, flags, 1];
    bytes.extend(0u32.to_le_bytes()); // body length
    bytes.extend(1u32.to_le_bytes()); // serial
    bytes.extend(0u32.to_le_bytes()); // length of the field array, set below
    bytes.extend([code, signature.len() as u8]);
    bytes.extend(signature.as_bytes());
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes.extend(value);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes.extend([3, 1, b's', 0]); // member
    bytes.extend(4u32.to_le_bytes());
    bytes.extend(b"Ping\0");
    let fields = (bytes.len() - 16) as u32;
    bytes[12..16].copy_from_slice(&fields.to_le_bytes());
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes
}

/// An encoded string or byte array: the length, then the data.
fn sized(data: &[u8]) -> Vec<u8> {
    let mut value = (data.len() as u32).to_le_bytes().to_vec();
    value.extend(data);
    value
}

/// A header whose extra field holds the string "x".
fn string_header(flags: u8, code: u8) -> Vec<u8> {
    header(flags, code, "s", &[sized(b"x"), vec![0]].concat())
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
        assert_eq!(
            read(string_header(0, code)).unwrap(),
            (0, ping.clone()),
            "{code}"
        );
    }
    let flags = 0x80 | Flags::NoReplyExpected as u8;
    assert_eq!(
        read(string_header(flags, 10)).unwrap(),
        (Flags::NoReplyExpected as u8, ping)
    );
}

#[test]
fn unknown_array_field_is_skipped_without_being_built() {
    let bytes = header(0, 10, "ay", &sized(&vec![7; 1 << 20]));
    let before = ALLOCATED.get();
    let result = read(bytes);
    let allocated = ALLOCATED.get() - before;
    assert_eq!(result.unwrap(), (0, Some("Ping".to_owned())));
    assert!(allocated < 4096, "allocated {allocated} bytes");
}

#[test]
fn header_field_code_zero_is_still_an_error() {
    assert!(read(string_header(0, 0)).is_err());
}
