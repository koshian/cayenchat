//! The xlib client's property transport, on a real X server. Run with
//! `scripts/test-zed-xim.sh`.

use super::*;

#[test]
fn repeated_sends_reuse_a_bounded_set_of_properties() {
    let xlib = xlib::Xlib::open().expect("libX11");
    // SAFETY: the display is checked before use and closed after the client.
    unsafe {
        let display = (xlib.XOpenDisplay)(core::ptr::null());
        assert!(!display.is_null(), "an X server (DISPLAY)");
        let root = (xlib.XDefaultRootWindow)(display);
        let window = (xlib.XCreateSimpleWindow)(display, root, 0, 0, 1, 1, 0, 0, 0);
        let atoms = Atoms::new_null::<ClientError, _>(|name| {
            Ok((xlib.XInternAtom)(display, name.as_ptr().cast(), 0))
        })
        .unwrap();
        let mut client = XlibClient {
            x: &xlib,
            display,
            im_window: window,
            server_owner_window: window,
            server_atom: 0,
            atoms,
            transport_max: 20,
            client_window: window,
            im_attributes: AHashMap::with_hasher(Default::default()),
            ic_attributes: AHashMap::with_hasher(Default::default()),
            buf: Vec::new(),
            sequence: 0,
        };

        // Too long for a client message, so it goes through a property.
        let request = Request::Connect {
            client_major_protocol_version: 1,
            client_minor_protocol_version: 0,
            endian: xim_parser::Endian::Native,
            client_auth_protocol_names: alloc::vec!["x".repeat(12).into()],
        };
        assert!(request.size() > 20);
        // One more than the sequence number can count, and nothing reads them.
        for _ in 0..=u32::from(u16::MAX) + 1 {
            client.send_req(request.clone()).unwrap();
        }

        let mut count = 0;
        let properties = (xlib.XListProperties)(display, window, &mut count);
        (xlib.XFree)(properties.cast());
        (xlib.XCloseDisplay)(display);
        assert_eq!(count, 21);
    }
}
