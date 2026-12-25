//! Which X11 key presses repeat a held key: the protocol does not say, and
//! `KeyDownEvent::is_held` has to (CayenChat #2035).

use std::collections::VecDeque;

use x11rb::protocol::{
    Event,
    xproto::{KeyPressEvent, KeyReleaseEvent},
};

/// How many repeats are remembered for a press that an input method has not
/// given back yet.
const REMEMBERED: usize = 64;

/// The keys held down, followed in the order of the X events. With detectable
/// auto-repeat a repeat is a press of a key that was not released, also when
/// the focus has moved to another of our windows meanwhile.
#[derive(Default)]
pub(crate) struct KeyRepeats {
    /// One bit per keycode, as in `KeymapNotify`.
    down: [u8; 32],
    /// The presses that were repeats, by keycode and time: an input method
    /// returns a press later, when the key may be up again.
    repeats: VecDeque<(u8, u32)>,
}

impl KeyRepeats {
    pub(crate) fn track(&mut self, event: &Event) {
        match event {
            Event::KeyPress(key) => self.press(key.detail, key.time),
            Event::KeyRelease(key) => self.release(key.detail),
            Event::KeymapNotify(keymap) => self.keymap(&keymap.keys),
            _ => {}
        }
    }

    fn press(&mut self, code: u8, time: u32) {
        let (byte, bit) = (usize::from(code / 8), 1 << (code % 8));
        if self.down[byte] & bit != 0 {
            if self.repeats.len() == REMEMBERED {
                self.repeats.pop_front();
            }
            self.repeats.push_back((code, time));
        }
        self.down[byte] |= bit;
    }

    fn release(&mut self, code: u8) {
        self.down[usize::from(code / 8)] &= !(1 << (code % 8));
    }

    /// Forgets the keys released while the focus was elsewhere. `keys` is the
    /// `KeymapNotify` that follows `FocusIn`: keycodes 8 and up.
    fn keymap(&mut self, keys: &[u8; 31]) {
        for (down, now) in self.down[1..].iter_mut().zip(keys) {
            *down &= now;
        }
    }

    pub(crate) fn is_repeat(&self, code: u8, time: u32) -> bool {
        self.repeats.contains(&(code, time))
    }
}

/// The latest `KeyRelease` of a batch of X events, held back until the next
/// event shows whether the server made it up to repeat a key.
#[derive(Default)]
pub(crate) struct HeldRelease(Option<KeyReleaseEvent>);

impl HeldRelease {
    pub(crate) fn release(&mut self, release: KeyReleaseEvent, events: &mut Vec<Event>) {
        self.flush(events);
        self.0 = Some(release);
    }

    /// Queues `press`. With `detectable` auto-repeat every release is real;
    /// without it, one right before a press of the same key is dropped.
    pub(crate) fn press(
        &mut self,
        press: KeyPressEvent,
        detectable: bool,
        events: &mut Vec<Event>,
    ) {
        if let Some(release) = self.0.take()
            && (detectable
                || release.detail != press.detail
                || press.time.saturating_sub(release.time) > 20)
        {
            events.push(Event::KeyRelease(release));
        }
        events.push(Event::KeyPress(press));
    }

    pub(crate) fn flush(&mut self, events: &mut Vec<Event>) {
        events.extend(self.0.take().map(Event::KeyRelease));
    }
}

#[cfg(test)]
mod tests {
    use x11rb::protocol::{
        Event,
        xproto::{KeyPressEvent, KeyReleaseEvent},
    };

    use super::{HeldRelease, KeyRepeats};

    fn key(detail: u8, time: u32) -> KeyPressEvent {
        KeyPressEvent {
            detail,
            time,
            ..Default::default()
        }
    }

    #[test]
    fn keys_released_together_are_both_up() {
        for detectable in [true, false] {
            let (mut held, mut events) = (HeldRelease::default(), Vec::new());
            held.press(key(25, 1), detectable, &mut events);
            held.press(key(26, 2), detectable, &mut events);
            held.release(KeyReleaseEvent { ..key(25, 100) }, &mut events);
            held.release(KeyReleaseEvent { ..key(26, 100) }, &mut events);
            held.press(key(25, 300), detectable, &mut events);
            held.flush(&mut events);

            let mut keys = KeyRepeats::default();
            events.iter().for_each(|event| keys.track(event));
            assert!(!keys.is_repeat(25, 300));
        }
    }

    #[test]
    fn only_a_made_up_release_is_dropped() {
        let releases = |detectable| {
            let (mut held, mut events) = (HeldRelease::default(), Vec::new());
            held.release(key(25, 100), &mut events);
            held.press(key(25, 100), detectable, &mut events);
            events
                .iter()
                .filter(|event| matches!(event, Event::KeyRelease(_)))
                .count()
        };
        assert_eq!(releases(true), 1);
        assert_eq!(releases(false), 0);
    }

    #[test]
    fn a_press_without_a_release_is_a_repeat() {
        let mut keys = KeyRepeats::default();
        keys.press(9, 1);
        keys.press(9, 2);
        assert!(!keys.is_repeat(9, 1));
        assert!(keys.is_repeat(9, 2));
        keys.release(9);
        keys.press(9, 3);
        assert!(!keys.is_repeat(9, 3));
        // An input method can give the repeat back after the release.
        assert!(keys.is_repeat(9, 2));
    }

    #[test]
    fn a_key_released_elsewhere_is_not_held() {
        let mut keys = KeyRepeats::default();
        keys.press(9, 1);
        keys.press(25, 1);
        // Only keycode 25 is still down when the focus comes back.
        let mut now = [0; 31];
        now[25 / 8 - 1] = 1 << (25 % 8);
        keys.keymap(&now);
        keys.press(9, 2);
        keys.press(25, 2);
        assert!(!keys.is_repeat(9, 2));
        assert!(keys.is_repeat(25, 2));
    }
}
