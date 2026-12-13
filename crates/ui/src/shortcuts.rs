// SPDX-License-Identifier: GPL-3.0-only
//! Navigation shortcuts as named actions.
//!
//! Each action has an id, the command it runs and the keys it has by default
//! on this platform. The user can replace an action's keys (#114): the setting
//! is the id → key pairs they changed, so a later change of a default keeps
//! the meaning of what they chose, and an action they did not touch follows
//! the defaults.
//!
//! A key is kept the way GPUI reports it when pressed. That is not always the
//! way it is typed: on macOS, Shift with a symbol key arrives as the shifted
//! character with Shift cleared (Cmd+Shift+[ is `cmd-{`), so matching and
//! saving by what arrives is what keeps a saved key working.

use crate::localization::Key;
use std::{collections::BTreeMap, rc::Rc};

use cayenchat_app::Command;
use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, OperatingSystem};

/// The modifiers of the secondary key alone (Cmd on macOS, Ctrl elsewhere),
/// for the tests; `Modifiers::secondary_key` needs an `App`.
#[cfg(test)]
pub(crate) fn secondary_modifiers() -> gpui::Modifiers {
    gpui::Modifiers {
        platform: HOST_OS == OperatingSystem::Mac,
        control: HOST_OS != OperatingSystem::Mac,
        ..Default::default()
    }
}

/// The system the keys are written for: GPUI spells the platform key `cmd`,
/// `super` or `win` by it.
pub const HOST_OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(target_os = "windows") {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

/// What the user changed: action id → key.
pub type Overrides = BTreeMap<String, String>;

/// What an action does: a navigation command of the application, or a
/// change of the view that the window makes without the application's state
/// knowing (#546).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Command(Command<'static>),
    /// Scroll the channel log to its newest line.
    ScrollToLatest,
    /// Fold or open the heading of the selection (#943).
    ToggleSelectedHeading,
    CollapseAllHeadings,
    ExpandAllHeadings,
}

pub struct ShortcutAction {
    pub id: &'static str,
    /// The texts of its name and of its one-sentence description.
    pub name: Key,
    pub hint: Key,
    pub target: Target,
    /// The keys it has until the user chooses another; all of them go.
    pub defaults: &'static [&'static str],
}

const fn action(
    id: &'static str,
    name: Key,
    hint: Key,
    command: Command<'static>,
    defaults: &'static [&'static str],
) -> ShortcutAction {
    ShortcutAction {
        id,
        name,
        hint,
        target: Target::Command(command),
        defaults,
    }
}

/// `mac` on macOS, `other` on Windows and Linux.
#[cfg(target_os = "macos")]
macro_rules! per_platform {
    ($mac:expr, $other:expr) => {
        $mac
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! per_platform {
    ($mac:expr, $other:expr) => {
        $other
    };
}

/// The actions the keys can be changed for. Decided in #72: on macOS the
/// bracket keys move between channels and (with Shift) servers; the arrow
/// keys stay for layouts where `[` and `]` are awkward.
pub const ACTIONS: &[ShortcutAction] = &[
    action(
        "previous_channel",
        Key::ShortcutPreviousChannel,
        Key::ShortcutPreviousChannelHint,
        Command::PreviousChannel,
        per_platform!(&["cmd-[", "ctrl-up"], &["alt-up"]),
    ),
    action(
        "next_channel",
        Key::ShortcutNextChannel,
        Key::ShortcutNextChannelHint,
        Command::NextChannel,
        per_platform!(&["cmd-]", "ctrl-down"], &["alt-down"]),
    ),
    action(
        "previous_active_channel",
        Key::ShortcutPreviousActiveChannel,
        Key::ShortcutPreviousActiveChannelHint,
        Command::PreviousActiveChannel,
        per_platform!(&["cmd-up", "cmd-alt-up"], &["ctrl-pageup"]),
    ),
    action(
        "next_active_channel",
        Key::ShortcutNextActiveChannel,
        Key::ShortcutNextActiveChannelHint,
        Command::NextActiveChannel,
        per_platform!(&["cmd-down", "cmd-alt-down"], &["ctrl-pagedown"]),
    ),
    // `cmd-{` and `cmd-}`: how macOS reports Cmd+Shift+[ and Cmd+Shift+].
    action(
        "previous_server",
        Key::ShortcutPreviousServer,
        Key::ShortcutPreviousServerHint,
        Command::PreviousServer,
        per_platform!(&["cmd-{", "ctrl-left"], &["alt-pageup"]),
    ),
    action(
        "next_server",
        Key::ShortcutNextServer,
        Key::ShortcutNextServerHint,
        Command::NextServer,
        per_platform!(&["cmd-}", "ctrl-right"], &["alt-pagedown"]),
    ),
    action(
        "previous_active_server",
        Key::ShortcutPreviousActiveServer,
        Key::ShortcutPreviousActiveServerHint,
        Command::PreviousActiveServer,
        per_platform!(&["cmd-alt-left"], &["ctrl-alt-pageup"]),
    ),
    action(
        "next_active_server",
        Key::ShortcutNextActiveServer,
        Key::ShortcutNextActiveServerHint,
        Command::NextActiveServer,
        per_platform!(&["cmd-alt-right"], &["ctrl-alt-pagedown"]),
    ),
    action(
        "previous_unread_channel",
        Key::ShortcutPreviousUnreadChannel,
        Key::ShortcutPreviousUnreadChannelHint,
        Command::PreviousUnreadChannel,
        per_platform!(&["ctrl-shift-tab", "alt-shift-space"], &["ctrl-shift-tab"]),
    ),
    action(
        "next_unread_channel",
        Key::ShortcutNextUnreadChannel,
        Key::ShortcutNextUnreadChannelHint,
        Command::NextUnreadChannel,
        per_platform!(&["ctrl-tab", "alt-space"], &["ctrl-tab"]),
    ),
    // M for mention; unused by the text input and the menu access keys.
    action(
        "next_notified_message",
        Key::ShortcutNextNotifiedMessage,
        Key::ShortcutNextNotifiedMessageHint,
        Command::NextNotifiedMessage,
        per_platform!(&["cmd-shift-m"], &["ctrl-shift-m"]),
    ),
    action(
        "previous_selected_channel",
        Key::ShortcutPreviousSelectedChannel,
        Key::ShortcutPreviousSelectedChannelHint,
        Command::PreviousSelectedChannel,
        per_platform!(&["alt-tab"], &["alt-left"]),
    ),
    // Ctrl+End is the text key for "to the end"; the draft binds plain End
    // only. Cmd+Down is taken (next active channel) and MacBooks have no End,
    // so J for "jump" there.
    ShortcutAction {
        id: "scroll_to_latest",
        name: Key::ShortcutScrollToLatest,
        hint: Key::ShortcutScrollToLatestHint,
        target: Target::ScrollToLatest,
        defaults: per_platform!(&["cmd-j"], &["ctrl-end"]),
    },
    // Channel tree headings (#943). Ctrl+Shift+Enter and Alt+Home/End are unused by
    // the draft; Cmd+Ctrl+arrows are free on macOS.
    ShortcutAction {
        id: "toggle_selected_heading",
        name: Key::ShortcutToggleSelectedHeading,
        hint: Key::ShortcutToggleSelectedHeadingHint,
        target: Target::ToggleSelectedHeading,
        defaults: per_platform!(&["cmd-alt-enter"], &["ctrl-shift-enter"]),
    },
    ShortcutAction {
        id: "collapse_all_headings",
        name: Key::ShortcutCollapseAllHeadings,
        hint: Key::ShortcutCollapseAllHeadingsHint,
        target: Target::CollapseAllHeadings,
        defaults: per_platform!(&["cmd-ctrl-up"], &["alt-home"]),
    },
    ShortcutAction {
        id: "expand_all_headings",
        name: Key::ShortcutExpandAllHeadings,
        hint: Key::ShortcutExpandAllHeadingsHint,
        target: Target::ExpandAllHeadings,
        defaults: per_platform!(&["cmd-ctrl-down"], &["alt-end"]),
    },
];

/// Whether pressing `keystroke` is how a character is typed on that system:
/// Option+letter on macOS (`å`, `ø`) and Ctrl+Alt+letter on Windows, where it
/// is AltGr. A shortcut on it would be matched before the character reaches
/// the draft and take that character away. `macos` and `windows` say which
/// system's rules apply.
pub fn types_text_on(keystroke: &Keystroke, macos: bool, windows: bool) -> bool {
    let modifiers = &keystroke.modifiers;
    let one_character = keystroke.key.chars().count() == 1;
    one_character
        && !modifiers.platform
        && ((macos && modifiers.alt && !modifiers.control)
            || (windows && modifiers.alt && modifiers.control))
}

/// Why a usable key is still better avoided, for a warning next to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caution {
    /// Ctrl+Option is how VoiceOver is operated on macOS.
    VoiceOver,
    /// Ctrl+Alt is AltGr on some Windows layouts.
    AltGr,
}

/// The caution for `keystroke` on the system `macos` / `windows` name, if any.
pub fn caution_on(keystroke: &Keystroke, macos: bool, windows: bool) -> Option<Caution> {
    let modifiers = &keystroke.modifiers;
    if macos && modifiers.control && modifiers.alt {
        Some(Caution::VoiceOver)
    } else if windows && modifiers.control && modifiers.alt && !modifiers.platform {
        Some(Caution::AltGr)
    } else {
        None
    }
}

/// [`caution_on`] for the system this is running on.
pub fn caution(keystroke: &Keystroke) -> Option<Caution> {
    caution_on(
        keystroke,
        cfg!(target_os = "macos"),
        cfg!(target_os = "windows"),
    )
}

/// A key a user may give an action, or `None`. One keystroke (no chords),
/// parsed as GPUI parses a binding, carrying a modifier or being a function
/// key: a bare letter would take the characters out of the draft, and a
/// modifier on its own is not a key. A combination that types a character
/// ([`types_text_on`], for the system this runs on) is not usable either.
pub fn usable_key(key: &str) -> Option<Keystroke> {
    usable_key_on(key, cfg!(target_os = "macos"), cfg!(target_os = "windows"))
}

/// [`usable_key`] for the given systems, as [`types_text_on`].
pub fn usable_key_on(key: &str, macos: bool, windows: bool) -> Option<Keystroke> {
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return None;
    }
    let keystroke = Keystroke::parse_with_os(key, HOST_OS).ok()?;
    if types_text_on(&keystroke, macos, windows) {
        return None;
    }
    let modifier_alone = matches!(
        keystroke.key.as_str(),
        "" | "shift" | "control" | "alt" | "platform" | "function"
    );
    let modifiers = &keystroke.modifiers;
    let carries_modifier =
        modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
    let function_key = keystroke
        .key
        .strip_prefix('f')
        .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
    (!modifier_alone && (carries_modifier || function_key)).then_some(keystroke)
}

/// The keys `action` has now: the one the user chose, if it is usable, else
/// the defaults.
pub fn keys(action: &ShortcutAction, overrides: &Overrides) -> Vec<String> {
    match overrides.get(action.id) {
        Some(key) if usable_key(key).is_some() => vec![key.clone()],
        _ => action
            .defaults
            .iter()
            .map(|key| (*key).to_owned())
            .collect(),
    }
}

/// The action bindings for the defaults and what the user changed.
/// Entries for unknown actions and unusable keys are ignored.
pub fn bindings(overrides: &Overrides, cx: &App) -> Vec<KeyBinding> {
    ACTIONS
        .iter()
        .flat_map(|action| {
            keys(action, overrides)
                .into_iter()
                .filter_map(|key| match action.target {
                    Target::Command(command) => crate::navigation_binding(&key, command, cx),
                    Target::ScrollToLatest => chat_window_binding(&key, crate::ScrollToLatest, cx),
                    Target::ToggleSelectedHeading => {
                        chat_window_binding(&key, crate::ToggleSelectedHeading, cx)
                    }
                    Target::CollapseAllHeadings => {
                        chat_window_binding(&key, crate::CollapseAllHeadings, cx)
                    }
                    Target::ExpandAllHeadings => {
                        chat_window_binding(&key, crate::ExpandAllHeadings, cx)
                    }
                })
        })
        .collect()
}

/// A `ChatWindow` binding for a key kept in the settings. `KeyBinding::new`
/// takes only a `'static` string; `KeyBinding::load` reads the key of the
/// settings. A key that does not parse binds nothing.
pub(crate) fn chat_window_binding(key: &str, action: impl Action, cx: &App) -> Option<KeyBinding> {
    let context = KeyBindingContextPredicate::parse("ChatWindow").ok()?;
    KeyBinding::load(
        key,
        Box::new(action),
        Some(Rc::new(context)),
        false,
        None,
        cx,
    )
    .ok()
}

/// Who holds a key. Conflicts are logged at startup and shown as warnings by
/// the shortcuts tab (#118).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Action(&'static str),
    /// A shortcut that cannot be changed (Send, Tab, settings, the digits).
    Fixed,
}

/// A key that more than one owner would take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub key: String,
    pub owners: Vec<Owner>,
}

/// The keys more than one owner takes, for the defaults and `overrides`.
/// `fixed` are the bindings that cannot be changed; a key matches one the way
/// GPUI would match it when pressed.
pub fn conflicts(overrides: &Overrides, fixed: &[KeyBinding]) -> Vec<Conflict> {
    let mut by_key: Vec<(String, Keystroke, Vec<Owner>)> = Vec::new();
    for action in ACTIONS {
        for key in keys(action, overrides) {
            let Some(keystroke) = usable_key(&key) else {
                continue;
            };
            let canonical = keystroke.unparse(HOST_OS);
            match by_key
                .iter_mut()
                .find(|(existing, _, _)| *existing == canonical)
            {
                Some((_, _, owners)) => {
                    if !owners.contains(&Owner::Action(action.id)) {
                        owners.push(Owner::Action(action.id));
                    }
                }
                None => by_key.push((canonical, keystroke, vec![Owner::Action(action.id)])),
            }
        }
    }
    by_key
        .into_iter()
        .filter_map(|(key, keystroke, mut owners)| {
            if fixed.iter().any(|binding| {
                binding.match_keystrokes(std::slice::from_ref(&keystroke)) == Some(false)
            }) {
                owners.push(Owner::Fixed);
            }
            (owners.len() > 1).then_some(Conflict { key, owners })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Navigate;

    fn overrides(pairs: &[(&str, &str)]) -> Overrides {
        pairs
            .iter()
            .map(|(id, key)| ((*id).to_owned(), (*key).to_owned()))
            .collect()
    }

    /// `bindings` for `overrides`; making a binding needs an `App`.
    fn made(overrides: &Overrides) -> Vec<KeyBinding> {
        gpui::TestAppContext::single().update(|cx| bindings(overrides, cx))
    }

    /// The shortcuts that cannot be changed, with the Ctrl channel keys.
    fn fixed() -> Vec<KeyBinding> {
        gpui::TestAppContext::single()
            .update(|cx| crate::fixed_bindings(cayenchat_storage::ChannelNumberModifier::Ctrl, cx))
    }

    /// (key, command) of every navigation binding made; actions that are not
    /// commands have their own test.
    fn navigation(overrides: &Overrides) -> Vec<(String, Command<'static>)> {
        made(overrides)
            .iter()
            .filter_map(|binding| {
                let key = binding.keystrokes()[0].unparse(HOST_OS);
                let command = binding
                    .action()
                    .as_any()
                    .downcast_ref::<Navigate>()?
                    .command;
                Some((key, command))
            })
            .collect()
    }

    #[test]
    fn the_defaults_are_the_keys_the_application_had_before_they_could_change() {
        let made = navigation(&Overrides::new());
        #[cfg(target_os = "macos")]
        let expected: &[(&str, Command)] = &[
            ("cmd-[", Command::PreviousChannel),
            ("ctrl-up", Command::PreviousChannel),
            ("cmd-]", Command::NextChannel),
            ("ctrl-down", Command::NextChannel),
            ("cmd-up", Command::PreviousActiveChannel),
            ("alt-cmd-up", Command::PreviousActiveChannel),
            ("cmd-down", Command::NextActiveChannel),
            ("alt-cmd-down", Command::NextActiveChannel),
            ("cmd-{", Command::PreviousServer),
            ("ctrl-left", Command::PreviousServer),
            ("cmd-}", Command::NextServer),
            ("ctrl-right", Command::NextServer),
            ("alt-cmd-left", Command::PreviousActiveServer),
            ("alt-cmd-right", Command::NextActiveServer),
            ("ctrl-shift-tab", Command::PreviousUnreadChannel),
            ("alt-shift-space", Command::PreviousUnreadChannel),
            ("ctrl-tab", Command::NextUnreadChannel),
            ("alt-space", Command::NextUnreadChannel),
            ("cmd-shift-m", Command::NextNotifiedMessage),
            ("alt-tab", Command::PreviousSelectedChannel),
        ];
        #[cfg(not(target_os = "macos"))]
        let expected: &[(&str, Command)] = &[
            ("alt-up", Command::PreviousChannel),
            ("alt-down", Command::NextChannel),
            ("ctrl-pageup", Command::PreviousActiveChannel),
            ("ctrl-pagedown", Command::NextActiveChannel),
            ("alt-pageup", Command::PreviousServer),
            ("alt-pagedown", Command::NextServer),
            ("ctrl-alt-pageup", Command::PreviousActiveServer),
            ("ctrl-alt-pagedown", Command::NextActiveServer),
            ("ctrl-shift-tab", Command::PreviousUnreadChannel),
            ("ctrl-tab", Command::NextUnreadChannel),
            ("ctrl-shift-m", Command::NextNotifiedMessage),
            ("alt-left", Command::PreviousSelectedChannel),
        ];
        let expected: Vec<(String, Command)> = expected
            .iter()
            .map(|(key, command)| ((*key).to_owned(), *command))
            .collect();
        assert_eq!(made.len(), expected.len(), "{made:?}");
        for pair in &expected {
            assert!(made.contains(pair), "missing {pair:?} in {made:?}");
        }
    }

    #[test]
    fn a_chosen_key_replaces_all_of_the_actions_defaults_and_only_its_own() {
        let changed = navigation(&overrides(&[("next_channel", "ctrl-shift-n")]));
        let next: Vec<_> = changed
            .iter()
            .filter(|(_, command)| *command == Command::NextChannel)
            .collect();
        assert_eq!(next.len(), 1, "{next:?}");
        assert_eq!(next[0].0, "ctrl-shift-n");
        // The other actions keep their defaults.
        let defaults = navigation(&Overrides::new());
        for pair in defaults
            .iter()
            .filter(|(_, command)| *command != Command::NextChannel)
        {
            assert!(changed.contains(pair), "{pair:?} was lost");
        }
    }

    #[test]
    fn unusable_entries_are_ignored_and_the_action_keeps_its_defaults() {
        let defaults = navigation(&Overrides::new());
        for (id, key) in [
            ("no_such_action", "ctrl-x"),
            ("next_channel", ""),
            ("next_channel", "banana-"),
            ("next_channel", "a"),
            ("next_channel", "shift-a"),
            ("next_channel", "shift"),
            ("next_channel", "ctrl"),
            ("next_channel", "cmd-k cmd-j"),
            ("next_channel", " cmd-k"),
        ] {
            assert_eq!(
                navigation(&overrides(&[(id, key)])),
                defaults,
                "{id} = {key:?}"
            );
        }
        // A function key needs no modifier; a modified key does.
        assert!(usable_key("f5").is_some());
        assert!(usable_key("ctrl-a").is_some());
        assert!(usable_key("cmd-}").is_some());
        assert!(usable_key("alt-shift-space").is_some());
        assert!(usable_key("home").is_none());
    }

    #[test]
    fn ctrl_option_and_ctrl_alt_carry_a_caution_where_they_are_taken() {
        let ctrl_alt_up = Keystroke::parse("ctrl-alt-up").unwrap();
        let cmd_ctrl_alt = Keystroke::parse("cmd-ctrl-alt-up").unwrap();
        let ctrl_up = Keystroke::parse("ctrl-up").unwrap();
        assert_eq!(
            caution_on(&ctrl_alt_up, true, false),
            Some(Caution::VoiceOver)
        );
        assert_eq!(caution_on(&ctrl_alt_up, false, true), Some(Caution::AltGr));
        assert_eq!(
            caution_on(&ctrl_alt_up, false, false),
            None,
            "Linux: no AltGr clash"
        );
        assert_eq!(
            caution_on(&cmd_ctrl_alt, true, false),
            Some(Caution::VoiceOver)
        );
        assert_eq!(
            caution_on(&cmd_ctrl_alt, false, true),
            None,
            "Win held: not AltGr"
        );
        assert_eq!(caution_on(&ctrl_up, true, true), None);
        // The shipped defaults carry no caution except where #72 has not
        // decided (Windows' Ctrl+Alt+PageUp/PageDown).
        for action in ACTIONS {
            for key in action.defaults {
                let keystroke = Keystroke::parse(key).unwrap();
                if cfg!(target_os = "macos") {
                    assert_eq!(caution(&keystroke), None, "{} {key}", action.id);
                }
            }
        }
    }

    #[test]
    fn a_combination_that_types_a_character_is_not_usable() {
        let alt_a = Keystroke::parse("alt-a").unwrap();
        let ctrl_alt_n = Keystroke::parse("ctrl-alt-n").unwrap();
        let cmd_alt_a = Keystroke::parse("cmd-alt-a").unwrap();
        let alt_space = Keystroke::parse("alt-space").unwrap();
        let ctrl_alt_pageup = Keystroke::parse("ctrl-alt-pageup").unwrap();
        // macOS: Option+letter types å, ø and the like.
        assert!(types_text_on(&alt_a, true, false));
        assert!(!types_text_on(&alt_a, false, false));
        // Windows: Ctrl+Alt is AltGr.
        assert!(types_text_on(&ctrl_alt_n, false, true));
        assert!(
            !types_text_on(&ctrl_alt_n, true, false),
            "Ctrl stops Option typing"
        );
        assert!(!types_text_on(&ctrl_alt_n, false, false));
        // With Cmd it is a shortcut, not typing; named keys never type text.
        assert!(!types_text_on(&cmd_alt_a, true, true));
        assert!(!types_text_on(&alt_space, true, true));
        assert!(!types_text_on(&ctrl_alt_pageup, true, true));
        // `usable_key` follows the system this runs on.
        assert_eq!(usable_key("alt-a").is_none(), cfg!(target_os = "macos"));
        assert_eq!(
            usable_key("ctrl-alt-n").is_none(),
            cfg!(target_os = "windows")
        );
        assert!(usable_key("cmd-alt-a").is_some());
    }

    #[test]
    fn a_changed_shortcut_in_the_saved_settings_counts_as_a_change_to_rebind() {
        use crate::ShortcutPrefs;
        let mut settings = cayenchat_storage::Settings::default();
        let before = ShortcutPrefs::from(&settings);
        assert_eq!(before, ShortcutPrefs::from(&settings));
        settings
            .keybindings
            .insert("next_channel".into(), "ctrl-shift-n".into());
        let after = ShortcutPrefs::from(&settings);
        assert_ne!(before, after, "the settings save rebinds only on a change");
        assert_eq!(after.overrides["next_channel"], "ctrl-shift-n");
    }

    #[test]
    fn the_defaults_conflict_with_nothing() {
        let fixed = fixed();
        assert_eq!(conflicts(&Overrides::new(), &fixed), Vec::new());
    }

    #[test]
    fn scrolling_to_the_latest_line_is_an_action_of_its_own_and_can_be_changed() {
        let latest = |overrides: &Overrides| {
            made(overrides)
                .iter()
                .filter(|binding| {
                    binding
                        .action()
                        .as_any()
                        .downcast_ref::<crate::ScrollToLatest>()
                        .is_some()
                })
                .map(|binding| binding.keystrokes()[0].unparse(HOST_OS))
                .collect::<Vec<_>>()
        };
        let default = if cfg!(target_os = "macos") {
            "cmd-j"
        } else {
            "ctrl-end"
        };
        assert_eq!(latest(&Overrides::new()), [default]);
        assert_eq!(
            latest(&overrides(&[("scroll_to_latest", "ctrl-shift-j")])),
            ["ctrl-shift-j"]
        );
    }

    #[test]
    fn two_actions_on_one_key_and_a_fixed_shortcut_are_conflicts() {
        let fixed = fixed();
        let shared = conflicts(
            &overrides(&[
                ("next_channel", "ctrl-shift-n"),
                ("next_server", "ctrl-shift-n"),
            ]),
            &fixed,
        );
        assert_eq!(
            shared,
            [Conflict {
                key: "ctrl-shift-n".into(),
                owners: vec![Owner::Action("next_channel"), Owner::Action("next_server")],
            }]
        );
        // Settings (Cmd+, / Ctrl+,) cannot be taken.
        let taken = conflicts(&overrides(&[("next_channel", "secondary-,")]), &fixed);
        assert_eq!(taken.len(), 1, "{taken:?}");
        assert_eq!(
            taken[0].owners,
            [Owner::Action("next_channel"), Owner::Fixed]
        );
        // The same key spelled another way is the same key.
        let respelled = conflicts(
            &overrides(&[
                ("next_channel", "shift-ctrl-n"),
                ("next_server", "ctrl-shift-n"),
            ]),
            &fixed,
        );
        assert_eq!(respelled.len(), 1, "{respelled:?}");
        // A key that is not usable is not a conflict (it is ignored).
        assert!(conflicts(&overrides(&[("next_channel", "a")]), &fixed).is_empty());
    }
}
