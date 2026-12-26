use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, Modifiers, SharedString};
use stardust_texts::t;

use super::{
    CloseWindow, Confirm, Dismiss, FindFile, FindText, FocusNext, FocusPrevious, Hide, HideOthers,
    Minimize, NewSession, OpenPalette, Quit, ReplaceText, SelectDown, SelectUp, ShowFiles,
    ShowGraph, ShowHome, ShowSettings, ShowWork, ToggleChanges, ToggleEvents, ToggleFullScreen,
    composer,
    context_menu::OpenMenu,
    explorer::{
        self, Discard, Enter, First, Last, Leave, Refresh, Rename,
        contents::{LeaveOut, MatchCase, ReplacePicked, UseExpression, WholeWord},
    },
    file_view::{
        CloseFile, DeleteNextWord, Find, GoToLine, Indent, Move, Next, NextFile, Previous,
        PreviousFile, Redo, Save, SwitchReading, Undo,
    },
    input::{
        Backspace, Copy, Cut, Delete, DeleteWord, Down, End, Home, Left, Newline, Paste, PasteText,
        Right, SelectAll, SelectLeft, SelectRight, Up,
    },
};
use crate::sheet::Motion;

struct Shortcut {
    place: &'static str,
    keys: String,
    action: Box<dyn Action>,
}

macro_rules! shortcuts {
    ($($place:literal { $($keys:literal => $action:expr,)+ })+) => {
        vec![$($(Shortcut {
            place: $place,
            keys: $keys.into(),
            action: Box::new($action),
        },)+)+]
    };
}

fn common() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "secondary-k" => OpenPalette,
            "secondary-n" => NewSession,
            "secondary-t" => ShowWork,
            "secondary-," => ShowSettings,
            "secondary-g" => ShowGraph,
            "secondary-e" => ShowFiles,
            "secondary-p" => FindFile,
            "secondary-shift-f" => FindText,
            "secondary-j" => ToggleEvents,
            "secondary-d" => ToggleChanges,
            "tab" => FocusNext,
            "shift-tab" => FocusPrevious,
            "escape" => Dismiss,
        }
        "Palette" {
            "up" => SelectUp,
            "down" => SelectDown,
            "enter" => Confirm,
        }
        "Form" {
            "secondary-enter" => Confirm,
        }
        "Menu > TextInput" {
            "enter" => Confirm,
        }
        "TextInput" {
            "backspace" => Backspace,
            "delete" => Delete,
            "left" => Left,
            "right" => Right,
            "shift-left" => SelectLeft,
            "shift-right" => SelectRight,
            "home" => Home,
            "end" => End,
            "secondary-a" => SelectAll,
            "secondary-v" => Paste,
            "secondary-shift-v" => PasteText,
            "secondary-c" => Copy,
            "secondary-x" => Cut,
        }
        "TextArea" {
            "up" => Up,
            "down" => Down,
            "enter" => Newline,
        }
        "FileView" {
            "secondary-f" => Find,
            "secondary-l" => GoToLine,
            "f3" => Next,
            "shift-f3" => Previous,
            "ctrl-tab" => NextFile,
            "ctrl-shift-tab" => PreviousFile,
            "secondary-w" => CloseFile,
            "secondary-s" => Save,
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
            "secondary-shift-m" => SwitchReading,
        }
        "FileBar > TextInput" {
            "enter" => Next,
            "shift-enter" => Previous,
        }
        "FileText" {
            "secondary-c" => Copy,
            "secondary-a" => SelectAll,
            "secondary-x" => Cut,
            "secondary-v" => Paste,
            "secondary-shift-v" => PasteText,
            "secondary-z" => Undo,
            "secondary-shift-z" => Redo,
            "backspace" => Backspace,
            "shift-backspace" => Backspace,
            "delete" => Delete,
            "enter" => Newline,
            "shift-enter" => Newline,
            "tab" => Indent,
        }
        "FilePage" {
            "secondary-c" => Copy,
            "secondary-a" => SelectAll,
            "up" => Move(Motion::Up, false),
            "down" => Move(Motion::Down, false),
            "pageup" => Move(Motion::PageUp, false),
            "pagedown" => Move(Motion::PageDown, false),
            "home" => Move(Motion::Top, false),
            "end" => Move(Motion::Bottom, false),
        }
        "Question" {
            "enter" => Confirm,
        }
        "Explorer" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "enter" => Confirm,
            "secondary-f" => FindFile,
            "f5" => Refresh,
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
            "f2" => Rename,
        }
        "Contents" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "f5" => Refresh,
        }
        "Contents > TextInput" {
            "enter" => Confirm,
            "alt-enter" => ReplacePicked,
        }
        "Tree" {
            "secondary-x" => Cut,
            "secondary-c" => Copy,
            "secondary-v" => Paste,
            "right" => Enter,
            "left" => Leave,
            "home" => First,
            "end" => Last,
        }
        "ContextMenu" {
            "up" => SelectUp,
            "down" => SelectDown,
            "home" => First,
            "end" => Last,
            "enter" => Confirm,
            "space" => Confirm,
        }
        "Sidebar" {
            "shift-f10" => OpenMenu,
            "menu" => OpenMenu,
        }
        "Talk" {
            "secondary-c" => Copy,
        }
        "DiffList" {
            "up" => SelectUp,
            "down" => SelectDown,
            "pageup" => explorer::PageUp,
            "pagedown" => explorer::PageDown,
            "home" => First,
            "end" => Last,
            "enter" => Confirm,
        }
        "Composer > TextArea" {
            "enter" => composer::Send,
            "shift-enter" => Newline,
        }
        "Commands > TextArea" {
            "up" => SelectUp,
            "down" => SelectDown,
            "enter" => Confirm,
            "tab" => Confirm,
        }
    }
}

fn mac() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "cmd-shift-h" => ShowHome,
            "cmd-shift-r" => ReplaceText,
            "cmd-w" => CloseWindow,
            "cmd-m" => Minimize,
            "ctrl-cmd-f" => ToggleFullScreen,
            "cmd-h" => Hide,
            "alt-cmd-h" => HideOthers,
            "cmd-q" => Quit,
        }
        "TextInput" {
            "alt-backspace" => DeleteWord,
            "cmd-left" => Home,
            "cmd-right" => End,
        }
        "FileText" {
            "alt-backspace" => DeleteWord,
            "alt-delete" => DeleteNextWord,
        }
        "FilePage" {
            "cmd-up" => Move(Motion::Top, false),
            "cmd-down" => Move(Motion::Bottom, false),
        }
        "Contents" {
            "alt-cmd-c" => MatchCase,
            "alt-cmd-w" => WholeWord,
            "alt-cmd-r" => UseExpression,
            "alt-cmd-x" => LeaveOut,
        }
        "Tree" {
            "cmd-backspace" => Discard,
            "delete" => Discard,
        }
    }
}

fn others() -> Vec<Shortcut> {
    shortcuts! {
        "" {
            "ctrl-h" => ShowHome,
            "ctrl-shift-h" => ReplaceText,
        }
        "TextInput" {
            "ctrl-backspace" => DeleteWord,
        }
        "FileText" {
            "ctrl-y" => Redo,
            "ctrl-backspace" => DeleteWord,
            "ctrl-delete" => DeleteNextWord,
        }
        "FilePage" {
            "ctrl-home" => Move(Motion::Top, false),
            "ctrl-end" => Move(Motion::Bottom, false),
        }
        "Contents" {
            "alt-c" => MatchCase,
            "alt-w" => WholeWord,
            "alt-r" => UseExpression,
            "alt-x" => LeaveOut,
        }
        "Tree" {
            "delete" => Discard,
        }
    }
}

fn moves(is_mac: bool) -> impl Iterator<Item = Shortcut> {
    let common = [
        ("left", Motion::Left),
        ("right", Motion::Right),
        ("up", Motion::Up),
        ("down", Motion::Down),
        ("pageup", Motion::PageUp),
        ("pagedown", Motion::PageDown),
        ("home", Motion::Home),
        ("end", Motion::End),
    ];
    let own: &[_] = match is_mac {
        true => &[
            ("alt-left", Motion::WordLeft),
            ("alt-right", Motion::WordRight),
            ("cmd-left", Motion::Home),
            ("cmd-right", Motion::End),
            ("cmd-up", Motion::Top),
            ("cmd-down", Motion::Bottom),
        ],
        false => &[
            ("ctrl-left", Motion::WordLeft),
            ("ctrl-right", Motion::WordRight),
            ("ctrl-home", Motion::Top),
            ("ctrl-end", Motion::Bottom),
        ],
    };
    common.into_iter().chain(own.iter().copied()).flat_map(|(keys, motion)| {
        [(keys.to_owned(), false), (format!("shift-{keys}"), true)].map(|(keys, extends)| {
            Shortcut { place: "FileText", keys, action: Box::new(Move(motion, extends)) }
        })
    })
}

fn all(is_mac: bool) -> impl Iterator<Item = Shortcut> {
    let own = if is_mac { mac() } else { others() };
    common().into_iter().chain(own).chain(moves(is_mac))
}

pub fn init(cx: &mut App) {
    let bindings: Vec<_> = all(cx.platform_info().is_mac())
        .map(|Shortcut { place, keys, action }| {
            let place = (!place.is_empty()).then(|| {
                KeyBindingContextPredicate::parse(place).expect("el sitio está bien escrito")
            });
            KeyBinding::load(&keys, action, place.map(Into::into), false, None, cx)
                .expect("el atajo está bien escrito")
        })
        .collect();
    cx.bind_keys(bindings);
}

pub fn shortcut(action: &dyn Action, cx: &App) -> SharedString {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut bindings = keymap.bindings_for_action(action);
    let Some([keys]) = bindings.next().map(KeyBinding::keystrokes) else {
        return SharedString::default();
    };
    label(keys.modifiers(), keys.key(), cx.platform_info().is_mac()).into()
}

fn label(modifiers: &Modifiers, key: &str, is_mac: bool) -> String {
    let Modifiers { control, alt, shift, platform, .. } = *modifiers;
    let names = match is_mac {
        true => [(control, "⌃"), (alt, "⌥"), (shift, "⇧"), (platform, "⌘")],
        false => [(control, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (platform, "Super")],
    };
    let key = match key {
        "backspace" if is_mac => "⌫".into(),
        "delete" if is_mac => "⌦".into(),
        "delete" => t!(explorer.delete_key).into(),
        key => key.to_uppercase(),
    };
    let mut parts: Vec<_> = names.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
    parts.push(&key);
    parts.join(if is_mac { "" } else { " " })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::{Keystroke, OperatingSystem};

    use super::*;

    const SYSTEMS: [OperatingSystem; 3] =
        [OperatingSystem::Mac, OperatingSystem::Linux, OperatingSystem::Windows];

    fn read(os: OperatingSystem) -> Vec<(&'static str, Keystroke, Box<dyn Action>)> {
        all(os == OperatingSystem::Mac)
            .map(|Shortcut { place, keys, action }| {
                KeyBindingContextPredicate::parse(if place.is_empty() { "Root" } else { place })
                    .unwrap();
                (place, Keystroke::parse_with_os(&keys, os).unwrap(), action)
            })
            .collect()
    }

    fn on(os: OperatingSystem, action: &dyn Action) -> String {
        let all = read(os);
        let (_, keys, _) = all.iter().find(|(_, _, own)| own.partial_eq(action)).unwrap();
        label(&keys.modifiers, &keys.key, os == OperatingSystem::Mac)
    }

    #[test]
    fn no_shortcut_hides_another_in_the_same_place() {
        for os in SYSTEMS {
            let mut seen = HashSet::new();
            for (place, keys, _) in read(os) {
                assert!(seen.insert((place, keys.unparse(os))), "{os:?}: {keys:?} en {place}");
            }
        }
    }

    #[test]
    fn each_system_uses_its_own_main_key() {
        for (_, keys, action) in read(OperatingSystem::Mac) {
            let kept = action.partial_eq(&NextFile)
                || action.partial_eq(&PreviousFile)
                || action.partial_eq(&ToggleFullScreen);
            assert!(kept || !keys.modifiers.control, "{keys:?}");
        }
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            for (_, keys, _) in read(os) {
                assert!(!keys.modifiers.platform, "{keys:?}");
            }
        }
    }

    #[test]
    fn shortcuts_are_written_the_way_each_system_does() {
        use OperatingSystem::{Linux, Mac, Windows};
        assert_eq!(
            [Mac, Linux, Windows].map(|os| on(os, &OpenPalette)),
            ["⌘K", "Ctrl K", "Ctrl K"]
        );
        assert_eq!([Mac, Linux].map(|os| on(os, &ShowHome)), ["⇧⌘H", "Ctrl H"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ShowSettings)), ["⌘,", "Ctrl ,"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Discard)), ["⌘⌫", t!(explorer.delete_key)]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Refresh)), ["F5", "F5"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &FindText)), ["⇧⌘F", "Ctrl Shift F"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &ReplaceText)), ["⇧⌘R", "Ctrl Shift H"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &MatchCase)), ["⌥⌘C", "Alt C"]);
        assert_eq!([Mac, Linux].map(|os| on(os, &Redo)), ["⇧⌘Z", "Ctrl Shift Z"]);
    }
}
